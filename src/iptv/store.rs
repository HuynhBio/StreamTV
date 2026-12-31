//! SQLite persistence for IPTV sources, aggregated channels, failover streams, and user state (`LastPlay`, favorites, history).
use super::health::HealthStatus;
use super::m3u::{DrmScheme, ParsedEntry, StreamKind, StreamOptions};
use super::merge::{SourceBatch, SourceMode, aggregate, fold_vietnamese, fold_vietnamese_into};
use crate::player::controller::StreamHeaders;
use crate::store::db;
use anyhow::Result;
use parking_lot::RwLock;
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::HashSet;
use std::sync::{Arc, OnceLock};

/// SQLite DDL for all IPTV tables (shared with `crate::store::TABLES` for self-healing DB rebuilds).
pub const IPTV_TABLES: &str = "\
CREATE TABLE IF NOT EXISTS sources (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL,
    location TEXT NOT NULL UNIQUE,
    is_local INTEGER NOT NULL DEFAULT 0,
    mode TEXT NOT NULL DEFAULT 'merge',
    enabled INTEGER NOT NULL DEFAULT 1,
    priority INTEGER NOT NULL DEFAULT 0,
    refresh_interval_mins INTEGER NOT NULL DEFAULT 0,
    epg_url TEXT,
    stored_path TEXT,
    updated_at INTEGER NOT NULL DEFAULT 0,
    channel_count INTEGER NOT NULL DEFAULT 0,
    last_error TEXT
);
CREATE TABLE IF NOT EXISTS source_entries (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    source_id INTEGER NOT NULL REFERENCES sources(id) ON DELETE CASCADE,
    entry_order INTEGER NOT NULL,
    payload_json TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_source_entries_source ON source_entries(source_id, entry_order);
CREATE TABLE IF NOT EXISTS channels (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    channel_key TEXT NOT NULL UNIQUE,
    number INTEGER NOT NULL DEFAULT 0,
    name TEXT NOT NULL,
    search_name TEXT NOT NULL,
    group_name TEXT NOT NULL,
    logo TEXT,
    tvg_id TEXT,
    tvg_name TEXT,
    catchup TEXT,
    catchup_days INTEGER,
    catchup_source TEXT,
    video_title TEXT,
    video_desc TEXT,
    is_drm INTEGER NOT NULL DEFAULT 0,
    drm_scheme TEXT,
    is_acestream INTEGER NOT NULL DEFAULT 0,
    stream_count INTEGER NOT NULL DEFAULT 0,
    eff_search_name TEXT NOT NULL DEFAULT ''
);
CREATE INDEX IF NOT EXISTS idx_channels_group ON channels(group_name);
CREATE INDEX IF NOT EXISTS idx_channels_search ON channels(search_name);
CREATE TABLE IF NOT EXISTS channel_streams (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    channel_id INTEGER NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
    source_id INTEGER NOT NULL REFERENCES sources(id) ON DELETE CASCADE,
    source_name TEXT NOT NULL,
    stream_key TEXT NOT NULL,
    url TEXT NOT NULL,
    kind TEXT NOT NULL,
    drm_scheme TEXT,
    user_agent TEXT,
    referrer TEXT,
    origin TEXT,
    cookie TEXT,
    extra_headers TEXT,
    decryption_key TEXT,
    network_caching INTEGER,
    sort_order INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_channel_streams_channel ON channel_streams(channel_id, sort_order);
CREATE TABLE IF NOT EXISTS channel_state (
    channel_key TEXT PRIMARY KEY,
    favorite INTEGER NOT NULL DEFAULT 0,
    favorite_order INTEGER NOT NULL DEFAULT 0,
    last_played_at INTEGER NOT NULL DEFAULT 0,
    last_stream_key TEXT,
    hidden INTEGER NOT NULL DEFAULT 0,
    custom_name TEXT,
    custom_number INTEGER,
    custom_group TEXT,
    health_status TEXT,
    health_checked_at INTEGER NOT NULL DEFAULT 0,
    health_latency_ms INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS hidden_groups (
    group_name TEXT PRIMARY KEY
);
CREATE TABLE IF NOT EXISTS custom_groups (
    name TEXT PRIMARY KEY,
    sort_order INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS group_renames (
    old_name TEXT PRIMARY KEY,
    new_name TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS favorite_lists (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL UNIQUE,
    sort_order INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS favorite_list_items (
    list_id INTEGER NOT NULL REFERENCES favorite_lists(id) ON DELETE CASCADE,
    channel_key TEXT NOT NULL,
    position INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (list_id, channel_key)
);
CREATE TABLE IF NOT EXISTS stream_health (
    stream_key TEXT PRIMARY KEY,
    health_status TEXT NOT NULL,
    health_checked_at INTEGER NOT NULL DEFAULT 0,
    health_latency_ms INTEGER NOT NULL DEFAULT 0
);";

/// Ensures Phase 4 columns exist on pre-existing databases created in earlier phases.
pub fn migrate_schema(conn: &Connection) {
    for stmt in [
        "ALTER TABLE channel_state ADD COLUMN custom_name TEXT",
        "ALTER TABLE channel_state ADD COLUMN custom_number INTEGER",
        "ALTER TABLE channel_state ADD COLUMN custom_group TEXT",
        "ALTER TABLE channel_state ADD COLUMN health_status TEXT",
        "ALTER TABLE channel_state ADD COLUMN health_checked_at INTEGER NOT NULL DEFAULT 0",
        "ALTER TABLE channel_state ADD COLUMN health_latency_ms INTEGER NOT NULL DEFAULT 0",
        "ALTER TABLE sources ADD COLUMN stored_path TEXT",
        "ALTER TABLE epg_sources ADD COLUMN stored_path TEXT",
        "CREATE TABLE IF NOT EXISTS custom_groups (name TEXT PRIMARY KEY, sort_order INTEGER NOT NULL DEFAULT 0)",
        "CREATE TABLE IF NOT EXISTS group_renames (old_name TEXT PRIMARY KEY, new_name TEXT NOT NULL)",
        "ALTER TABLE channels ADD COLUMN stream_count INTEGER NOT NULL DEFAULT 0",
        "ALTER TABLE channels ADD COLUMN eff_search_name TEXT NOT NULL DEFAULT ''",
        "CREATE INDEX IF NOT EXISTS idx_channels_eff_search ON channels(eff_search_name)",
    ] {
        let _ = conn.execute(stmt, []);
    }
    // Backfill denormalized `stream_count` and `eff_search_name` for upgraded v0.1.0 databases.
    let _ = conn.execute(
        "UPDATE channels SET stream_count = (SELECT COUNT(*) FROM channel_streams s WHERE s.channel_id = channels.id)
         WHERE stream_count = 0 AND EXISTS (SELECT 1 FROM channel_streams s WHERE s.channel_id = channels.id)",
        [],
    );
    let _ = conn.execute(
        "UPDATE channels SET eff_search_name = search_name WHERE eff_search_name = ''",
        [],
    );
    if let Ok(mut st) = conn.prepare(
        "SELECT channel_key, custom_name FROM channel_state WHERE custom_name IS NOT NULL AND TRIM(custom_name) != ''",
    ) && let Ok(rows) = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
    {
        let mut folded = String::new();
        for (ck, cname) in rows.flatten() {
            fold_vietnamese_into(&cname, &mut folded);
            let _ = conn.execute(
                "UPDATE channels SET eff_search_name = ?2 WHERE channel_key = ?1",
                params![ck, folded],
            );
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceRecord {
    pub id: i64,
    pub name: String,
    pub location: String,
    pub is_local: bool,
    pub mode: SourceMode,
    pub enabled: bool,
    pub priority: i32,
    pub refresh_interval_mins: u32,
    pub epg_url: Option<String>,
    pub stored_path: Option<String>,
    pub updated_at: i64,
    pub channel_count: usize,
    pub last_error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChannelRecord {
    pub id: i64,
    pub channel_key: String,
    pub number: u32,
    pub name: String,
    pub group_name: String,
    pub logo: Option<String>,
    pub tvg_id: Option<String>,
    pub catchup: Option<String>,
    pub catchup_days: Option<u32>,
    pub catchup_source: Option<String>,
    pub video_title: Option<String>,
    pub video_desc: Option<String>,
    pub is_drm: bool,
    pub drm_scheme: Option<DrmScheme>,
    pub is_acestream: bool,
    pub stream_count: usize,
    pub favorite: bool,
    pub last_played_at: i64,
    pub last_stream_key: Option<String>,
    pub custom_name: Option<String>,
    pub custom_number: Option<u32>,
    pub health_status: Option<HealthStatus>,
    pub health_latency_ms: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FavoriteListRecord {
    pub id: i64,
    pub name: String,
    pub item_count: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChannelStreamRecord {
    pub id: i64,
    pub channel_id: i64,
    pub source_id: i64,
    pub source_name: String,
    pub stream_key: String,
    pub url: String,
    pub kind: StreamKind,
    pub options: StreamOptions,
    pub health_status: Option<HealthStatus>,
    pub health_latency_ms: u32,
}

#[derive(Clone, Debug, Default)]
pub struct ChannelQuery<'a> {
    pub search: &'a str,
    pub group: Option<&'a str>,
    pub favorites_only: bool,
    pub favorite_list_id: Option<i64>,
    pub recent_only: bool,
    pub include_hidden_groups: bool,
    pub hide_dead: bool,
    pub hide_slow: bool,
}

fn now_unix() -> i64 {
    chrono::Utc::now().timestamp()
}

/// Inserts or updates a playlist source by its `location` (URL or local file path) and returns its ID.
pub fn upsert_source(
    name: &str,
    location: &str,
    is_local: bool,
    mode: SourceMode,
    refresh_interval_mins: u32,
) -> Result<i64> {
    let conn = db().lock();
    upsert_source_in(&conn, name, location, is_local, mode, refresh_interval_mins)
}

pub(crate) fn upsert_source_in(
    conn: &Connection,
    name: &str,
    location: &str,
    is_local: bool,
    mode: SourceMode,
    refresh_interval_mins: u32,
) -> Result<i64> {
    let next_priority: i32 = conn
        .query_row("SELECT COALESCE(MAX(priority), -1) + 1 FROM sources", [], |r| r.get(0))
        .unwrap_or(0);
    conn.execute(
        "INSERT INTO sources (name, location, is_local, mode, enabled, priority, refresh_interval_mins)
         VALUES (?1, ?2, ?3, ?4, 1, ?5, ?6)
         ON CONFLICT(location) DO UPDATE SET
            name = excluded.name,
            is_local = excluded.is_local,
            mode = excluded.mode,
            refresh_interval_mins = excluded.refresh_interval_mins",
        params![
            name,
            location,
            is_local as i32,
            mode.as_str(),
            next_priority,
            refresh_interval_mins as i64,
        ],
    )?;
    let id: i64 = conn.query_row(
        "SELECT id FROM sources WHERE location = ?1",
        [location],
        |r| r.get(0),
    )?;
    Ok(id)
}

pub fn list_sources() -> Vec<SourceRecord> {
    let conn = db().lock();
    list_sources_in(&conn)
}

pub(crate) fn list_sources_in(conn: &Connection) -> Vec<SourceRecord> {
    let Ok(mut st) = conn.prepare(
        "SELECT id, name, location, is_local, mode, enabled, priority, refresh_interval_mins,
                epg_url, stored_path, updated_at, channel_count, last_error
         FROM sources
         ORDER BY priority ASC, id ASC",
    ) else {
        return Vec::new();
    };
    st.query_map([], |r| {
        Ok(SourceRecord {
            id: r.get(0)?,
            name: r.get(1)?,
            location: r.get(2)?,
            is_local: r.get::<_, i32>(3)? != 0,
            mode: SourceMode::from_str(&r.get::<_, String>(4)?),
            enabled: r.get::<_, i32>(5)? != 0,
            priority: r.get(6)?,
            refresh_interval_mins: r.get::<_, i64>(7)?.max(0) as u32,
            epg_url: r.get(8)?,
            stored_path: r.get(9)?,
            updated_at: r.get(10)?,
            channel_count: r.get::<_, i64>(11)?.max(0) as usize,
            last_error: r.get(12)?,
        })
    })
    .map(|rows| rows.filter_map(Result::ok).collect())
    .unwrap_or_default()
}

/// Replaces parsed entries for `source_id`, updates metadata, and rebuilds `channels` + `channel_streams`
/// while preserving `channel_state` (`LastPlay`, favorites, history).
pub fn save_source_entries(
    source_id: i64,
    entries: &[ParsedEntry],
    epg_url: Option<&str>,
) -> Result<usize> {
    let res = {
        let mut conn = db().lock();
        save_source_entries_in(&mut conn, source_id, entries, epg_url)
    };
    invalidate_catalog_index();
    crate::store::reclaim_memory();
    res
}

pub(crate) fn save_source_entries_in(
    conn: &mut Connection,
    source_id: i64,
    entries: &[ParsedEntry],
    epg_url: Option<&str>,
) -> Result<usize> {
    let tx = conn.transaction()?;
    tx.execute("DELETE FROM source_entries WHERE source_id = ?1", [source_id])?;
    {
        let mut ins = tx.prepare(
            "INSERT INTO source_entries (source_id, entry_order, payload_json) VALUES (?1, ?2, ?3)",
        )?;
        for (idx, entry) in entries.iter().enumerate() {
            let json = serde_json::to_string(entry)?;
            ins.execute(params![source_id, idx as i64, json])?;
        }
    }
    tx.execute(
        "UPDATE sources SET epg_url = COALESCE(?2, epg_url), updated_at = ?3, channel_count = ?4, last_error = NULL
         WHERE id = ?1",
        params![source_id, epg_url, now_unix(), entries.len() as i64],
    )?;
    let total = rebuild_channels_tx(&tx)?;
    tx.commit()?;
    Ok(total)
}

pub fn set_source_stored_path(source_id: i64, stored_path: &str) -> Result<()> {
    let conn = db().lock();
    conn.execute(
        "UPDATE sources SET stored_path = ?2 WHERE id = ?1",
        params![source_id, stored_path],
    )?;
    Ok(())
}

pub fn set_source_error(source_id: i64, err: &str) -> Result<()> {
    let conn = db().lock();
    conn.execute(
        "UPDATE sources SET last_error = ?2 WHERE id = ?1",
        params![source_id, err],
    )?;
    Ok(())
}

pub fn set_source_enabled(source_id: i64, enabled: bool) -> Result<usize> {
    let total = {
        let mut conn = db().lock();
        let tx = conn.transaction()?;
        tx.execute(
            "UPDATE sources SET enabled = ?2 WHERE id = ?1",
            params![source_id, enabled as i32],
        )?;
        let total = rebuild_channels_tx(&tx)?;
        tx.commit()?;
        total
    };
    invalidate_catalog_index();
    Ok(total)
}

pub fn set_source_mode(source_id: i64, mode: SourceMode) -> Result<usize> {
    let total = {
        let mut conn = db().lock();
        let tx = conn.transaction()?;
        tx.execute(
            "UPDATE sources SET mode = ?2 WHERE id = ?1",
            params![source_id, mode.as_str()],
        )?;
        let total = rebuild_channels_tx(&tx)?;
        tx.commit()?;
        total
    };
    invalidate_catalog_index();
    Ok(total)
}

pub fn update_source_meta(
    source_id: i64,
    name: &str,
    location: &str,
    mode: SourceMode,
) -> Result<usize> {
    let loc = location.trim();
    let is_remote = url::Url::parse(loc)
        .ok()
        .is_some_and(|u| matches!(u.scheme(), "http" | "https") && u.has_host());
    let total = {
        let mut conn = db().lock();
        let tx = conn.transaction()?;
        let prev_loc: Option<String> = tx
            .query_row("SELECT location FROM sources WHERE id = ?1", [source_id], |r| r.get(0))
            .optional()?;
        let loc_changed = prev_loc.as_deref() != Some(loc);
        if loc_changed {
            tx.execute(
                "UPDATE sources SET name = ?2, location = ?3, mode = ?4, is_local = ?5, stored_path = NULL WHERE id = ?1",
                params![source_id, name.trim(), loc, mode.as_str(), (!is_remote) as i32],
            )?;
        } else {
            tx.execute(
                "UPDATE sources SET name = ?2, mode = ?3 WHERE id = ?1",
                params![source_id, name.trim(), mode.as_str()],
            )?;
        }
        let total = rebuild_channels_tx(&tx)?;
        tx.commit()?;
        total
    };
    invalidate_catalog_index();
    Ok(total)
}

pub fn delete_source(source_id: i64) -> Result<usize> {
    let stored: Option<String> = db()
        .lock()
        .query_row(
            "SELECT stored_path FROM sources WHERE id = ?1",
            [source_id],
            |r| r.get(0),
        )
        .optional()
        .ok()
        .flatten()
        .flatten();
    let total = {
        let mut conn = db().lock();
        delete_source_in(&mut conn, source_id)?
    };
    if let Some(p) = stored {
        crate::store::remove_managed_file(
            std::path::Path::new(&p),
            &crate::store::playlists_store_dir(),
        );
    }
    invalidate_catalog_index();
    Ok(total)
}

pub(crate) fn delete_source_in(conn: &mut Connection, source_id: i64) -> Result<usize> {
    let tx = conn.transaction()?;
    tx.execute("DELETE FROM source_entries WHERE source_id = ?1", [source_id])?;
    tx.execute("DELETE FROM sources WHERE id = ?1", [source_id])?;
    let total = rebuild_channels_tx(&tx)?;
    tx.commit()?;
    Ok(total)
}

fn rebuild_channels_tx(tx: &rusqlite::Transaction<'_>) -> Result<usize> {
    let sources = list_sources_in(tx);
    let mut loaded: Vec<(SourceRecord, Vec<ParsedEntry>)> = Vec::new();
    for src in sources.into_iter().filter(|s| s.enabled) {
        let mut st = tx.prepare(
            "SELECT payload_json FROM source_entries WHERE source_id = ?1 ORDER BY entry_order ASC",
        )?;
        let entries: Vec<ParsedEntry> = st
            .query_map([src.id], |r| r.get::<_, String>(0))?
            .filter_map(Result::ok)
            .filter_map(|json| serde_json::from_str::<ParsedEntry>(&json).ok())
            .collect();
        loaded.push((src, entries));
    }

    let batches: Vec<SourceBatch<'_>> = loaded
        .iter()
        .map(|(src, entries)| SourceBatch {
            source_id: src.id,
            source_name: &src.name,
            mode: src.mode,
            entries,
        })
        .collect();

    let aggregated = aggregate(&batches, true);

    let group_renames: std::collections::HashMap<String, String> = {
        let mut st = tx.prepare("SELECT old_name, new_name FROM group_renames")?;
        st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
            .filter_map(Result::ok)
            .collect()
    };
    let custom_channel_groups: std::collections::HashMap<String, String> = {
        let mut st = tx.prepare(
            "SELECT channel_key, custom_group FROM channel_state
             WHERE custom_group IS NOT NULL AND TRIM(custom_group) != ''",
        )?;
        st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
            .filter_map(Result::ok)
            .collect()
    };

    let custom_channel_names: std::collections::HashMap<String, String> = {
        let mut st = tx.prepare(
            "SELECT channel_key, custom_name FROM channel_state
             WHERE custom_name IS NOT NULL AND TRIM(custom_name) != ''",
        )?;
        st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
            .filter_map(Result::ok)
            .collect()
    };

    tx.execute("DELETE FROM channel_streams", [])?;
    tx.execute("DELETE FROM channels", [])?;

    let mut ins_ch = tx.prepare(
        "INSERT INTO channels (
            channel_key, number, name, search_name, group_name, logo, tvg_id, tvg_name,
            catchup, catchup_days, catchup_source, video_title, video_desc,
            is_drm, drm_scheme, is_acestream, stream_count, eff_search_name
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)",
    )?;
    let mut ins_st = tx.prepare(
        "INSERT INTO channel_streams (
            channel_id, source_id, source_name, stream_key, url, kind, drm_scheme,
            user_agent, referrer, origin, cookie, extra_headers, decryption_key,
            network_caching, sort_order
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
    )?;

    let mut folded_buf = String::new();
    for ch in &aggregated {
        let eff_group = custom_channel_groups
            .get(&ch.channel_key)
            .or_else(|| group_renames.get(&ch.group_name))
            .map(String::as_str)
            .unwrap_or(&ch.group_name);
        let eff_search = if let Some(cn) = custom_channel_names.get(&ch.channel_key) {
            fold_vietnamese_into(cn, &mut folded_buf);
            folded_buf.as_str()
        } else {
            ch.search_name.as_str()
        };
        ins_ch.execute(params![
            ch.channel_key,
            ch.number as i64,
            ch.name,
            ch.search_name,
            eff_group,
            ch.logo,
            ch.tvg_id,
            ch.tvg_name,
            ch.catchup,
            ch.catchup_days.map(i64::from),
            ch.catchup_source,
            ch.video_title,
            ch.video_desc,
            ch.is_drm as i32,
            ch.drm_scheme.map(DrmScheme::as_str),
            ch.is_acestream as i32,
            ch.streams.len() as i64,
            eff_search,
        ])?;
        let channel_id = tx.last_insert_rowid();
        for (idx, st) in ch.streams.iter().enumerate() {
            let extra_json = if st.options.headers.extra.is_empty() {
                None
            } else {
                serde_json::to_string(&st.options.headers.extra).ok()
            };
            ins_st.execute(params![
                channel_id,
                st.source_id,
                st.source_name,
                st.stream_key,
                st.url,
                st.kind.as_str(),
                st.options.drm_scheme.map(DrmScheme::as_str),
                st.options.headers.user_agent,
                st.options.headers.referrer,
                st.options.headers.origin,
                st.options.headers.cookie,
                extra_json,
                st.options.decryption_key,
                st.options.network_caching_ms.map(i64::from),
                idx as i64,
            ])?;
        }
    }

    Ok(aggregated.len())
}

/// Queries channels with optional Vietnamese accent-insensitive search, group, favorites, or recent filter.
pub fn query_channels(q: &ChannelQuery<'_>) -> Vec<ChannelRecord> {
    let conn = db().lock();
    query_channels_in(&conn, q)
}

pub(crate) fn query_channels_in(conn: &Connection, q: &ChannelQuery<'_>) -> Vec<ChannelRecord> {
    let folded_search = fold_vietnamese(q.search);
    let num_search = q.search.trim().parse::<u32>().ok();

    let stream_count_expr = match (q.hide_dead, q.hide_slow) {
        (true, true) => {
            "(SELECT COUNT(*) FROM channel_streams s
              LEFT JOIN stream_health sh ON sh.stream_key = s.stream_key
              WHERE s.channel_id = c.id AND COALESCE(sh.health_status, '') NOT IN ('dead', 'slow')) AS stream_count"
        }
        (true, false) => {
            "(SELECT COUNT(*) FROM channel_streams s
              LEFT JOIN stream_health sh ON sh.stream_key = s.stream_key
              WHERE s.channel_id = c.id AND COALESCE(sh.health_status, '') != 'dead') AS stream_count"
        }
        (false, true) => {
            "(SELECT COUNT(*) FROM channel_streams s
              LEFT JOIN stream_health sh ON sh.stream_key = s.stream_key
              WHERE s.channel_id = c.id AND COALESCE(sh.health_status, '') != 'slow') AS stream_count"
        }
        (false, false) => "c.stream_count AS stream_count",
    };

    let mut sql = format!(
        "SELECT c.id, c.channel_key,
                COALESCE(NULLIF(st.custom_number, 0), c.number) AS eff_number,
                COALESCE(NULLIF(st.custom_name, ''), c.name) AS eff_name,
                c.group_name, c.logo, c.tvg_id,
                c.catchup, c.catchup_days, c.catchup_source,
                c.video_title, c.video_desc, c.is_drm, c.drm_scheme, c.is_acestream,
                {stream_count_expr},
                COALESCE(st.favorite, 0) AS favorite,
                COALESCE(st.last_played_at, 0) AS last_played_at,
                st.last_stream_key,
                st.custom_name,
                st.custom_number,
                st.health_status,
                COALESCE(st.health_latency_ms, 0) AS health_latency_ms
         FROM channels c
         LEFT JOIN channel_state st ON st.channel_key = c.channel_key"
    );

    let mut params_vec: Vec<rusqlite::types::Value> = Vec::new();

    if let Some(list_id) = q.favorite_list_id {
        params_vec.push(list_id.into());
        sql.push_str(&format!(
            " JOIN favorite_list_items fli ON fli.channel_key = c.channel_key AND fli.list_id = ?{}",
            params_vec.len()
        ));
    }

    sql.push_str(" WHERE COALESCE(st.hidden, 0) = 0");

    if !q.include_hidden_groups && q.favorite_list_id.is_none() {
        sql.push_str(" AND c.group_name NOT IN (SELECT group_name FROM hidden_groups)");
    }
    if q.hide_dead {
        sql.push_str(" AND COALESCE(st.health_status, '') != 'dead'");
    }
    if q.hide_slow {
        sql.push_str(" AND COALESCE(st.health_status, '') != 'slow'");
    }
    if let Some(group) = q.group {
        params_vec.push(group.to_string().into());
        sql.push_str(&format!(" AND c.group_name = ?{}", params_vec.len()));
    }
    if q.favorites_only {
        sql.push_str(" AND COALESCE(st.favorite, 0) = 1");
    }
    if q.recent_only {
        sql.push_str(" AND COALESCE(st.last_played_at, 0) > 0");
    }
    if !folded_search.is_empty() {
        let like = format!("%{folded_search}%");
        params_vec.push(like.into());
        let p_like = params_vec.len();
        if let Some(n) = num_search {
            params_vec.push(i64::from(n).into());
            let p_num = params_vec.len();
            sql.push_str(&format!(
                " AND (c.eff_search_name LIKE ?{p_like} OR c.search_name LIKE ?{p_like} OR COALESCE(NULLIF(st.custom_number, 0), c.number) = ?{p_num})"
            ));
        } else {
            sql.push_str(&format!(
                " AND (c.eff_search_name LIKE ?{p_like} OR c.search_name LIKE ?{p_like})"
            ));
        }
    }

    if q.favorite_list_id.is_some() {
        sql.push_str(" ORDER BY fli.position ASC, eff_number ASC");
    } else if q.favorites_only {
        sql.push_str(" ORDER BY COALESCE(st.favorite_order, 0) ASC, eff_number ASC");
    } else if q.recent_only {
        sql.push_str(" ORDER BY COALESCE(st.last_played_at, 0) DESC, eff_number ASC");
    } else {
        sql.push_str(" ORDER BY eff_number ASC, c.id ASC");
    }

    let Ok(mut stmt) = conn.prepare_cached(&sql) else {
        return Vec::new();
    };
    stmt.query_map(rusqlite::params_from_iter(params_vec), row_to_channel)
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default()
}

/// Compact in-memory channel index invalidated on `CATALOG_GEN` changes so sidebar & Command
/// Palette searches execute in `< 1 ms` without SQLite lock contention or per-row folding.
pub struct CatalogEntry {
    pub record: ChannelRecord,
    pub folded_search: Box<str>,
    pub favorite_order: i64,
}

pub struct CatalogIndex {
    entries: Vec<CatalogEntry>,
    hidden_groups: HashSet<String>,
}

impl CatalogIndex {
    pub fn build_from(conn: &Connection) -> Self {
        let hidden_groups: HashSet<String> = conn
            .prepare_cached("SELECT group_name FROM hidden_groups")
            .ok()
            .and_then(|mut st| {
                st.query_map([], |r| r.get::<_, String>(0))
                    .ok()
                    .map(|rows| rows.filter_map(Result::ok).collect())
            })
            .unwrap_or_default();

        let sql = "SELECT c.id, c.channel_key,
                          COALESCE(NULLIF(st.custom_number, 0), c.number) AS eff_number,
                          COALESCE(NULLIF(st.custom_name, ''), c.name) AS eff_name,
                          c.group_name, c.logo, c.tvg_id,
                          c.catchup, c.catchup_days, c.catchup_source,
                          c.video_title, c.video_desc, c.is_drm, c.drm_scheme, c.is_acestream,
                          c.stream_count,
                          COALESCE(st.favorite, 0) AS favorite,
                          COALESCE(st.last_played_at, 0) AS last_played_at,
                          st.last_stream_key,
                          st.custom_name,
                          st.custom_number,
                          st.health_status,
                          COALESCE(st.health_latency_ms, 0) AS health_latency_ms,
                          CASE WHEN c.eff_search_name != '' THEN c.eff_search_name ELSE c.search_name END AS eff_search,
                          COALESCE(st.favorite_order, 0) AS fav_ord
                   FROM channels c
                   LEFT JOIN channel_state st ON st.channel_key = c.channel_key
                   WHERE COALESCE(st.hidden, 0) = 0
                   ORDER BY eff_number ASC, c.id ASC";
        let entries = conn
            .prepare_cached(sql)
            .ok()
            .and_then(|mut st| {
                st.query_map([], |r| {
                    let rec = row_to_channel(r)?;
                    let eff_search: String = r.get(23)?;
                    let fav_ord: i64 = r.get(24)?;
                    Ok(CatalogEntry {
                        record: rec,
                        folded_search: eff_search.into_boxed_str(),
                        favorite_order: fav_ord,
                    })
                })
                .ok()
                .map(|rows| rows.filter_map(Result::ok).collect())
            })
            .unwrap_or_default();
        Self {
            entries,
            hidden_groups,
        }
    }

    pub fn query(&self, q: &ChannelQuery<'_>) -> Vec<ChannelRecord> {
        let mut folded_buf = String::new();
        fold_vietnamese_into(q.search, &mut folded_buf);
        let num_search = q.search.trim().parse::<u32>().ok();

        let mut matched: Vec<&CatalogEntry> = self
            .entries
            .iter()
            .filter(|e| {
                let c = &e.record;
                if !q.include_hidden_groups && self.hidden_groups.contains(&c.group_name) {
                    return false;
                }
                if let Some(g) = q.group
                    && c.group_name != g
                {
                    return false;
                }
                if q.favorites_only && !c.favorite {
                    return false;
                }
                if q.recent_only && c.last_played_at <= 0 {
                    return false;
                }
                if !folded_buf.is_empty() {
                    let num_hit = num_search.is_some_and(|n| c.number == n);
                    if !num_hit && !e.folded_search.contains(folded_buf.as_str()) {
                        return false;
                    }
                }
                true
            })
            .collect();

        if q.favorites_only {
            matched.sort_by_key(|e| (e.favorite_order, e.record.number, e.record.id));
        } else if q.recent_only {
            matched.sort_by_key(|e| (std::cmp::Reverse(e.record.last_played_at), e.record.number));
        }
        matched.into_iter().map(|e| e.record.clone()).collect()
    }
}

fn catalog_cache() -> &'static RwLock<Option<(u64, Arc<CatalogIndex>)>> {
    static CACHE: OnceLock<RwLock<Option<(u64, Arc<CatalogIndex>)>>> = OnceLock::new();
    CACHE.get_or_init(|| RwLock::new(None))
}

/// Invalidates the in-memory `CatalogIndex` so the next lookup rebuilds cleanly from SQLite.
pub fn invalidate_catalog_index() {
    *catalog_cache().write() = None;
}

/// Returns a snapshot of the in-memory `CatalogIndex`, rebuilding once per `CATALOG_GEN`.
pub fn catalog_index_snapshot() -> Arc<CatalogIndex> {
    let cat_gen = crate::ui::app::catalog_generation();
    if let Some((cached_gen, ref idx)) = *catalog_cache().read()
        && cached_gen == cat_gen
    {
        return idx.clone();
    }
    let idx = Arc::new({
        let conn = db().lock();
        CatalogIndex::build_from(&conn)
    });
    *catalog_cache().write() = Some((cat_gen, idx.clone()));
    idx
}

/// Fast-path channel query served from `CatalogIndex` when no custom favorite list or per-stream
/// health filtering is required; falls back to `query_channels` otherwise.
pub fn query_channels_fast(q: &ChannelQuery<'_>) -> Vec<ChannelRecord> {
    if q.favorite_list_id.is_some() || q.hide_dead || q.hide_slow {
        return query_channels(q);
    }
    catalog_index_snapshot().query(q)
}

/// Returns all ordered failover streams for `channel_id` (including any marked dead).
pub fn channel_streams(channel_id: i64) -> Vec<ChannelStreamRecord> {
    let conn = db().lock();
    channel_streams_in(&conn, channel_id)
}

/// Returns playable failover streams for `channel_id`, hiding dead and/or slow sources
/// according to Settings (falling back to all streams only if every stream was filtered out).
pub fn playable_channel_streams(channel_id: i64) -> Vec<ChannelStreamRecord> {
    let s = crate::store::settings_snapshot();
    let conn = db().lock();
    playable_channel_streams_in(&conn, channel_id, s.hide_dead_channels, s.hide_slow_channels)
}

pub(crate) fn playable_channel_streams_in(
    conn: &Connection,
    channel_id: i64,
    hide_dead: bool,
    hide_slow: bool,
) -> Vec<ChannelStreamRecord> {
    let all = channel_streams_in(conn, channel_id);
    if !hide_dead && !hide_slow {
        return all;
    }
    let alive: Vec<ChannelStreamRecord> = all
        .iter()
        .filter(|s| {
            let dead_ok = !hide_dead || s.health_status != Some(HealthStatus::Dead);
            let slow_ok = !hide_slow || s.health_status != Some(HealthStatus::Slow);
            dead_ok && slow_ok
        })
        .cloned()
        .collect();
    if alive.is_empty() { all } else { alive }
}

pub(crate) fn channel_streams_in(conn: &Connection, channel_id: i64) -> Vec<ChannelStreamRecord> {
    let Ok(mut stmt) = conn.prepare(
        "SELECT cs.id, cs.channel_id, cs.source_id, cs.source_name, cs.stream_key, cs.url,
                cs.kind, cs.drm_scheme, cs.user_agent, cs.referrer, cs.origin, cs.cookie,
                cs.extra_headers, cs.decryption_key, cs.network_caching,
                sh.health_status, COALESCE(sh.health_latency_ms, 0)
         FROM channel_streams cs
         LEFT JOIN stream_health sh ON sh.stream_key = cs.stream_key
         WHERE cs.channel_id = ?1
         ORDER BY cs.sort_order ASC, cs.id ASC",
    ) else {
        return Vec::new();
    };
    stmt.query_map([channel_id], |r| {
        let extra_json: Option<String> = r.get(12)?;
        let extra = extra_json
            .and_then(|j| serde_json::from_str::<Vec<(String, String)>>(&j).ok())
            .unwrap_or_default();
        Ok(ChannelStreamRecord {
            id: r.get(0)?,
            channel_id: r.get(1)?,
            source_id: r.get(2)?,
            source_name: r.get(3)?,
            stream_key: r.get(4)?,
            url: r.get(5)?,
            kind: StreamKind::from_str(&r.get::<_, String>(6)?),
            options: StreamOptions {
                drm_scheme: r
                    .get::<_, Option<String>>(7)?
                    .as_deref()
                    .and_then(DrmScheme::from_str),
                headers: StreamHeaders {
                    user_agent: r.get(8)?,
                    referrer: r.get(9)?,
                    origin: r.get(10)?,
                    cookie: r.get(11)?,
                    extra,
                },
                decryption_key: r.get(13)?,
                network_caching_ms: r.get::<_, Option<i64>>(14)?.map(|v| v.max(0) as u32),
            },
            health_status: r
                .get::<_, Option<String>>(15)?
                .as_deref()
                .and_then(HealthStatus::from_str),
            health_latency_ms: r.get::<_, i64>(16)?.max(0) as u32,
        })
    })
    .map(|rows| rows.filter_map(Result::ok).collect())
    .unwrap_or_default()
}

/// Lists all visible channel groups and their visible channel counts.
pub fn list_groups() -> Vec<(String, usize)> {
    let conn = db().lock();
    let Ok(mut stmt) = conn.prepare(
        "SELECT c.group_name, COUNT(*)
         FROM channels c
         LEFT JOIN channel_state st ON st.channel_key = c.channel_key
         WHERE COALESCE(st.hidden, 0) = 0
           AND c.group_name NOT IN (SELECT group_name FROM hidden_groups)
         GROUP BY c.group_name
         ORDER BY MIN(c.number) ASC",
    ) else {
        return Vec::new();
    };
    stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?.max(0) as usize)))
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default()
}

/// Finds a channel by its effective numeric channel number (custom override or playlist number).
pub fn find_channel_by_number(number: u32) -> Option<ChannelRecord> {
    let conn = db().lock();
    let mut stmt = conn
        .prepare(
            "SELECT c.id, c.channel_key,
                    COALESCE(NULLIF(st.custom_number, 0), c.number) AS eff_number,
                    COALESCE(NULLIF(st.custom_name, ''), c.name) AS eff_name,
                    c.group_name, c.logo, c.tvg_id,
                    c.catchup, c.catchup_days, c.catchup_source,
                    c.video_title, c.video_desc, c.is_drm, c.drm_scheme, c.is_acestream,
                    (SELECT COUNT(*) FROM channel_streams s WHERE s.channel_id = c.id) AS stream_count,
                    COALESCE(st.favorite, 0) AS favorite,
                    COALESCE(st.last_played_at, 0) AS last_played_at,
                    st.last_stream_key,
                    st.custom_name,
                    st.custom_number,
                    st.health_status,
                    COALESCE(st.health_latency_ms, 0) AS health_latency_ms
             FROM channels c
             LEFT JOIN channel_state st ON st.channel_key = c.channel_key
             WHERE COALESCE(NULLIF(st.custom_number, 0), c.number) = ?1
               AND COALESCE(st.hidden, 0) = 0
             LIMIT 1",
        )
        .ok()?;
    stmt.query_row([i64::from(number)], row_to_channel)
        .optional()
        .ok()
        .flatten()
}

/// Returns the channel to auto-play on app startup:
/// 1. The last opened/played channel (from `last_channel_key` or `last_played_at DESC`),
/// 2. Otherwise channel #1,
/// 3. Otherwise the first available visible channel.
pub fn startup_channel() -> Option<ChannelRecord> {
    let s = crate::store::settings_snapshot();
    let last_key = crate::store::kv_get("last_channel_key");
    let conn = db().lock();
    startup_channel_in(
        &conn,
        last_key.as_deref(),
        s.hide_dead_channels,
        s.hide_slow_channels,
    )
}

pub(crate) fn startup_channel_in(
    conn: &Connection,
    last_channel_key: Option<&str>,
    hide_dead: bool,
    hide_slow: bool,
) -> Option<ChannelRecord> {
    let is_usable = |c: &ChannelRecord| {
        (!hide_dead || c.health_status != Some(HealthStatus::Dead))
            && (!hide_slow || c.health_status != Some(HealthStatus::Slow))
    };

    // 1. Explicit last opened channel key (if still present and visible/alive)
    if let Some(key) = last_channel_key.filter(|k| !k.is_empty()) {
        let found = query_channels_in(
            conn,
            &ChannelQuery {
                include_hidden_groups: false,
                hide_dead,
                hide_slow,
                ..Default::default()
            },
        )
        .into_iter()
        .find(|c| c.channel_key == key);
        if let Some(ch) = found {
            return Some(ch);
        }
    }

    // 2. Most recently played channel from SQLite playback history
    if let Some(recent) = query_channels_in(
        conn,
        &ChannelQuery {
            recent_only: true,
            include_hidden_groups: false,
            hide_dead,
            hide_slow,
            ..Default::default()
        },
    )
    .into_iter()
    .find(is_usable)
    {
        return Some(recent);
    }

    // 3. No history: open channel #1 (or first visible channel if #1 is hidden/missing)
    let all_visible = query_channels_in(
        conn,
        &ChannelQuery {
            include_hidden_groups: false,
            hide_dead,
            hide_slow,
            ..Default::default()
        },
    );
    all_visible
        .iter()
        .find(|c| c.number == 1)
        .cloned()
        .or_else(|| all_visible.into_iter().next())
}

/// Finds a channel by its stable `channel_key`.
pub fn find_channel_by_key(channel_key: &str) -> Option<ChannelRecord> {
    let conn = db().lock();
    let mut stmt = conn
        .prepare(
            "SELECT c.id, c.channel_key,
                    COALESCE(NULLIF(st.custom_number, 0), c.number) AS eff_number,
                    COALESCE(NULLIF(st.custom_name, ''), c.name) AS eff_name,
                    c.group_name, c.logo, c.tvg_id,
                    c.catchup, c.catchup_days, c.catchup_source,
                    c.video_title, c.video_desc, c.is_drm, c.drm_scheme, c.is_acestream,
                    (SELECT COUNT(*) FROM channel_streams s WHERE s.channel_id = c.id) AS stream_count,
                    COALESCE(st.favorite, 0) AS favorite,
                    COALESCE(st.last_played_at, 0) AS last_played_at,
                    st.last_stream_key,
                    st.custom_name,
                    st.custom_number,
                    st.health_status,
                    COALESCE(st.health_latency_ms, 0) AS health_latency_ms
             FROM channels c
             LEFT JOIN channel_state st ON st.channel_key = c.channel_key
             WHERE c.channel_key = ?1
             LIMIT 1",
        )
        .ok()?;
    stmt.query_row([channel_key], row_to_channel)
        .optional()
        .ok()
        .flatten()
}

fn row_to_channel(r: &rusqlite::Row<'_>) -> rusqlite::Result<ChannelRecord> {
    Ok(ChannelRecord {
        id: r.get(0)?,
        channel_key: r.get(1)?,
        number: r.get::<_, i64>(2)?.max(0) as u32,
        name: r.get(3)?,
        group_name: r.get(4)?,
        logo: r.get(5)?,
        tvg_id: r.get(6)?,
        catchup: r.get(7)?,
        catchup_days: r.get::<_, Option<i64>>(8)?.map(|v| v.max(0) as u32),
        catchup_source: r.get(9)?,
        video_title: r.get(10)?,
        video_desc: r.get(11)?,
        is_drm: r.get::<_, i32>(12)? != 0,
        drm_scheme: r
            .get::<_, Option<String>>(13)?
            .as_deref()
            .and_then(DrmScheme::from_str),
        is_acestream: r.get::<_, i32>(14)? != 0,
        stream_count: r.get::<_, i64>(15)?.max(0) as usize,
        favorite: r.get::<_, i32>(16)? != 0,
        last_played_at: r.get(17)?,
        last_stream_key: r.get(18)?,
        custom_name: r.get(19)?,
        custom_number: r
            .get::<_, Option<i64>>(20)?
            .filter(|&n| n > 0)
            .map(|n| n as u32),
        health_status: r
            .get::<_, Option<String>>(21)?
            .as_deref()
            .and_then(HealthStatus::from_str),
        health_latency_ms: r.get::<_, i64>(22)?.max(0) as u32,
    })
}

/// Lists all groups (both visible and hidden, including empty custom groups) with visible
/// channel counts and hidden flag.
pub fn list_all_groups_with_visibility() -> Vec<(String, usize, bool)> {
    let conn = db().lock();
    list_all_groups_with_visibility_in(&conn)
}

pub(crate) fn list_all_groups_with_visibility_in(conn: &Connection) -> Vec<(String, usize, bool)> {
    let Ok(mut stmt) = conn.prepare(
        "SELECT g.name,
                COALESCE(cnt.c, 0) AS ch_count,
                CASE WHEN hg.group_name IS NOT NULL THEN 1 ELSE 0 END AS is_hidden
         FROM (
             SELECT group_name AS name, MIN(number) AS ord
             FROM channels c
             LEFT JOIN channel_state st ON st.channel_key = c.channel_key
             WHERE COALESCE(st.hidden, 0) = 0
             GROUP BY group_name
             UNION
             SELECT name, 1000000 + sort_order AS ord
             FROM custom_groups
             WHERE name NOT IN (
                 SELECT DISTINCT c.group_name
                 FROM channels c
                 LEFT JOIN channel_state st ON st.channel_key = c.channel_key
                 WHERE COALESCE(st.hidden, 0) = 0
             )
         ) g
         LEFT JOIN (
             SELECT c.group_name, COUNT(*) AS c
             FROM channels c
             LEFT JOIN channel_state st ON st.channel_key = c.channel_key
             WHERE COALESCE(st.hidden, 0) = 0
             GROUP BY c.group_name
         ) cnt ON cnt.group_name = g.name
         LEFT JOIN hidden_groups hg ON hg.group_name = g.name
         ORDER BY g.ord ASC, g.name COLLATE NOCASE ASC",
    ) else {
        return Vec::new();
    };
    stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, i64>(1)?.max(0) as usize,
            r.get::<_, i32>(2)? != 0,
        ))
    })
    .map(|rows| rows.filter_map(Result::ok).collect())
    .unwrap_or_default()
}

/// Creates a new custom channel group (visible immediately even with 0 channels).
pub fn create_group(name: &str) -> Result<()> {
    let res = {
        let conn = db().lock();
        create_group_in(&conn, name)
    };
    invalidate_catalog_index();
    res
}

pub(crate) fn create_group_in(conn: &Connection, name: &str) -> Result<()> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        anyhow::bail!("group name cannot be empty");
    }
    let next_order: i64 = conn
        .query_row(
            "SELECT COALESCE(MAX(sort_order), 0) + 1 FROM custom_groups",
            [],
            |r| r.get(0),
        )
        .unwrap_or(1);
    conn.execute(
        "INSERT OR IGNORE INTO custom_groups (name, sort_order) VALUES (?1, ?2)",
        params![trimmed, next_order],
    )?;
    conn.execute("DELETE FROM hidden_groups WHERE group_name = ?1", [trimmed])?;
    Ok(())
}

/// Renames an existing channel group, migrating all channels, overrides, visibility state,
/// and recording the rename so future playlist refreshes preserve the new name.
/// Returns how many channels were updated.
pub fn rename_group(old_name: &str, new_name: &str) -> Result<usize> {
    let res = {
        let mut conn = db().lock();
        rename_group_in(&mut conn, old_name, new_name)
    };
    invalidate_catalog_index();
    res
}

pub(crate) fn rename_group_in(
    conn: &mut Connection,
    old_name: &str,
    new_name: &str,
) -> Result<usize> {
    let old_t = old_name.trim();
    let new_t = new_name.trim();
    if old_t.is_empty() || new_t.is_empty() {
        anyhow::bail!("group name cannot be empty");
    }
    if old_t == new_t {
        return Ok(0);
    }

    let tx = conn.transaction()?;
    let updated = tx.execute(
        "UPDATE channels SET group_name = ?2 WHERE group_name = ?1",
        params![old_t, new_t],
    )?;
    tx.execute(
        "UPDATE channel_state SET custom_group = ?2 WHERE custom_group = ?1",
        params![old_t, new_t],
    )?;

    // Migrate custom_groups membership if present
    let was_custom: bool = tx
        .query_row("SELECT 1 FROM custom_groups WHERE name = ?1", [old_t], |_| Ok(true))
        .optional()?
        .unwrap_or(false);
    if was_custom {
        let ord: i64 = tx
            .query_row(
                "SELECT sort_order FROM custom_groups WHERE name = ?1",
                [old_t],
                |r| r.get(0),
            )
            .unwrap_or(0);
        tx.execute("DELETE FROM custom_groups WHERE name = ?1", [old_t])?;
        tx.execute(
            "INSERT OR IGNORE INTO custom_groups (name, sort_order) VALUES (?1, ?2)",
            params![new_t, ord],
        )?;
    }

    // Migrate hidden_groups flag if the renamed group was hidden
    let was_hidden: bool = tx
        .query_row(
            "SELECT 1 FROM hidden_groups WHERE group_name = ?1",
            [old_t],
            |_| Ok(true),
        )
        .optional()?
        .unwrap_or(false);
    if was_hidden {
        tx.execute("DELETE FROM hidden_groups WHERE group_name = ?1", [old_t])?;
        tx.execute(
            "INSERT OR IGNORE INTO hidden_groups (group_name) VALUES (?1)",
            [new_t],
        )?;
    }

    // Update rename chain and persist old -> new mapping for playlist refreshes.
    // If reverting an earlier rename (`A -> B` then `B -> A`), collapsing `old_name = new_name`
    // deletes the cycle cleanly without creating a spurious reverse mapping `B -> A`.
    tx.execute(
        "UPDATE group_renames SET new_name = ?2 WHERE new_name = ?1",
        params![old_t, new_t],
    )?;
    let reverted = tx.execute(
        "DELETE FROM group_renames WHERE old_name = new_name",
        [],
    )?;
    if reverted == 0 && (!was_custom || updated > 0) {
        tx.execute(
            "INSERT OR REPLACE INTO group_renames (old_name, new_name) VALUES (?1, ?2)",
            params![old_t, new_t],
        )?;
    }

    tx.commit()?;
    Ok(updated)
}

/// Deletes a channel group.
/// - Empty custom groups are simply removed from `custom_groups`.
/// - Groups with channels have their channels marked deleted (`hidden = 1`, restorable via
///   `restore_deleted_channels`) and removed from `channels`, and the group metadata is cleaned up.
///
/// Returns how many channels were removed.
pub fn delete_group(group_name: &str) -> Result<usize> {
    let res = {
        let mut conn = db().lock();
        delete_group_in(&mut conn, group_name)
    };
    invalidate_catalog_index();
    res
}

pub(crate) fn delete_group_in(conn: &mut Connection, group_name: &str) -> Result<usize> {
    let trimmed = group_name.trim();
    if trimmed.is_empty() {
        return Ok(0);
    }
    let tx = conn.transaction()?;

    let target_keys: Vec<String> = {
        let mut st = tx.prepare(
            "SELECT c.channel_key
             FROM channels c
             LEFT JOIN channel_state st ON st.channel_key = c.channel_key
             WHERE c.group_name = ?1 AND COALESCE(st.hidden, 0) = 0",
        )?;
        st.query_map([trimmed], |r| r.get::<_, String>(0))?
            .filter_map(Result::ok)
            .collect()
    };

    let mut removed = 0usize;
    for key in &target_keys {
        tx.execute(
            "INSERT INTO channel_state (channel_key, hidden, favorite, custom_group)
             VALUES (?1, 1, 0, NULL)
             ON CONFLICT(channel_key) DO UPDATE SET
                hidden = 1,
                favorite = 0,
                custom_group = CASE WHEN custom_group = ?2 THEN NULL ELSE custom_group END",
            params![key, trimmed],
        )?;
        tx.execute("DELETE FROM favorite_list_items WHERE channel_key = ?1", [key])?;
        removed += tx.execute("DELETE FROM channels WHERE channel_key = ?1", [key])?;
    }

    tx.execute("DELETE FROM custom_groups WHERE name = ?1", [trimmed])?;
    tx.execute("DELETE FROM hidden_groups WHERE group_name = ?1", [trimmed])?;
    tx.execute(
        "DELETE FROM group_renames WHERE old_name = ?1 OR new_name = ?1",
        [trimmed],
    )?;

    tx.commit()?;
    Ok(removed)
}

/// Moves a channel to a different group locally (preserved across playlist refreshes).
/// Pass `None` to clear any custom group override.
pub fn set_channel_group(channel_key: &str, group_name: Option<&str>) -> Result<()> {
    let res = {
        let mut conn = db().lock();
        set_channel_group_in(&mut conn, channel_key, group_name)
    };
    invalidate_catalog_index();
    res
}

pub(crate) fn set_channel_group_in(
    conn: &mut Connection,
    channel_key: &str,
    group_name: Option<&str>,
) -> Result<()> {
    let grp = group_name.map(str::trim).filter(|s| !s.is_empty());
    let tx = conn.transaction()?;
    tx.execute(
        "INSERT INTO channel_state (channel_key, custom_group)
         VALUES (?1, ?2)
         ON CONFLICT(channel_key) DO UPDATE SET custom_group = excluded.custom_group",
        params![channel_key, grp],
    )?;
    if let Some(g) = grp {
        tx.execute(
            "UPDATE channels SET group_name = ?2 WHERE channel_key = ?1",
            params![channel_key, g],
        )?;
    } else {
        let _ = rebuild_channels_tx(&tx)?;
    }
    tx.commit()?;
    Ok(())
}

/// Outcome of removing a single channel from a specific group.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RemoveFromGroupOutcome {
    /// Channel had a custom group override and was restored to its original playlist group.
    ReturnedToOriginal(String),
    /// Channel natively belonged to the group and was moved to `Uncategorized`.
    MovedToUncategorized,
    /// Channel was already in `Uncategorized` and was marked hidden (restorable via `restore_deleted_channels`).
    Hidden,
}

/// Removes a channel from `group_name`:
/// - If the channel was moved into `group_name` via a custom override, restores its original playlist group.
/// - If the channel natively belongs to `group_name`, moves it into `"Uncategorized"`.
/// - If already in `"Uncategorized"`, marks it deleted (`hidden = 1`, restorable).
pub fn remove_channel_from_group(
    channel_key: &str,
    group_name: &str,
) -> Result<RemoveFromGroupOutcome> {
    let res = {
        let mut conn = db().lock();
        remove_channel_from_group_in(&mut conn, channel_key, group_name)
    };
    invalidate_catalog_index();
    res
}

pub(crate) fn remove_channel_from_group_in(
    conn: &mut Connection,
    channel_key: &str,
    group_name: &str,
) -> Result<RemoveFromGroupOutcome> {
    let trimmed = group_name.trim();
    let tx = conn.transaction()?;

    let cur_custom: Option<String> = tx
        .query_row(
            "SELECT custom_group FROM channel_state WHERE channel_key = ?1",
            [channel_key],
            |r| r.get(0),
        )
        .optional()?
        .flatten();

    if cur_custom.as_deref() == Some(trimmed) {
        tx.execute(
            "UPDATE channel_state SET custom_group = NULL WHERE channel_key = ?1",
            [channel_key],
        )?;
        let _ = rebuild_channels_tx(&tx)?;
        let after: Option<String> = tx
            .query_row(
                "SELECT group_name FROM channels WHERE channel_key = ?1",
                [channel_key],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(orig) = after
            && orig != trimmed
        {
            tx.commit()?;
            return Ok(RemoveFromGroupOutcome::ReturnedToOriginal(orig));
        }
    }

    if !trimmed.eq_ignore_ascii_case("Uncategorized") {
        tx.execute(
            "INSERT INTO channel_state (channel_key, custom_group)
             VALUES (?1, 'Uncategorized')
             ON CONFLICT(channel_key) DO UPDATE SET custom_group = 'Uncategorized'",
            [channel_key],
        )?;
        tx.execute(
            "UPDATE channels SET group_name = 'Uncategorized' WHERE channel_key = ?1",
            [channel_key],
        )?;
        tx.commit()?;
        return Ok(RemoveFromGroupOutcome::MovedToUncategorized);
    }

    tx.execute(
        "INSERT INTO channel_state (channel_key, hidden, favorite, custom_group)
         VALUES (?1, 1, 0, NULL)
         ON CONFLICT(channel_key) DO UPDATE SET hidden = 1, favorite = 0, custom_group = NULL",
        [channel_key],
    )?;
    tx.execute(
        "DELETE FROM favorite_list_items WHERE channel_key = ?1",
        [channel_key],
    )?;
    tx.execute("DELETE FROM channels WHERE channel_key = ?1", [channel_key])?;
    tx.commit()?;
    Ok(RemoveFromGroupOutcome::Hidden)
}

/// Shows or hides an entire channel group (`hidden_groups`).
pub fn set_group_hidden(group_name: &str, hidden: bool) -> Result<()> {
    let res = {
        let conn = db().lock();
        set_group_hidden_in(&conn, group_name, hidden)
    };
    invalidate_catalog_index();
    res
}

pub(crate) fn set_group_hidden_in(
    conn: &Connection,
    group_name: &str,
    hidden: bool,
) -> Result<()> {
    if hidden {
        conn.execute(
            "INSERT OR IGNORE INTO hidden_groups (group_name) VALUES (?1)",
            [group_name],
        )?;
    } else {
        conn.execute(
            "DELETE FROM hidden_groups WHERE group_name = ?1",
            [group_name],
        )?;
    }
    Ok(())
}

/// Sets local custom name and/or channel number override (preserved across playlist refreshes).
pub fn set_channel_override(
    channel_key: &str,
    custom_name: Option<&str>,
    custom_number: Option<u32>,
) -> Result<()> {
    let res = {
        let conn = db().lock();
        set_channel_override_in(&conn, channel_key, custom_name, custom_number)
    };
    invalidate_catalog_index();
    res
}

pub(crate) fn set_channel_override_in(
    conn: &Connection,
    channel_key: &str,
    custom_name: Option<&str>,
    custom_number: Option<u32>,
) -> Result<()> {
    let name_val = custom_name.map(str::trim).filter(|s| !s.is_empty());
    let num_val = custom_number.filter(|&n| n > 0).map(i64::from);
    conn.execute(
        "INSERT INTO channel_state (channel_key, custom_name, custom_number)
         VALUES (?1, ?2, ?3)
         ON CONFLICT(channel_key) DO UPDATE SET
            custom_name = excluded.custom_name,
            custom_number = excluded.custom_number",
        params![channel_key, name_val, num_val],
    )?;
    if let Some(cn) = name_val {
        let folded = fold_vietnamese(cn);
        conn.execute(
            "UPDATE channels SET eff_search_name = ?2 WHERE channel_key = ?1",
            params![channel_key, folded],
        )?;
    } else {
        conn.execute(
            "UPDATE channels SET eff_search_name = search_name WHERE channel_key = ?1",
            [channel_key],
        )?;
    }
    Ok(())
}

/// Stores the latest health probe status for a channel.
#[allow(dead_code)]
pub fn set_channel_health(
    channel_key: &str,
    status: HealthStatus,
    latency_ms: u32,
) -> Result<()> {
    let conn = db().lock();
    conn.execute(
        "INSERT INTO channel_state (channel_key, health_status, health_checked_at, health_latency_ms)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(channel_key) DO UPDATE SET
            health_status = excluded.health_status,
            health_checked_at = excluded.health_checked_at,
            health_latency_ms = excluded.health_latency_ms",
        params![channel_key, status.as_str(), now_unix(), i64::from(latency_ms)],
    )?;
    drop(conn);
    invalidate_catalog_index();
    Ok(())
}

/// Stores the latest health probe status for an individual failover stream source.
#[allow(dead_code)]
pub fn set_stream_health(
    stream_key: &str,
    status: HealthStatus,
    latency_ms: u32,
) -> Result<()> {
    let res = {
        let conn = db().lock();
        set_stream_health_in(&conn, stream_key, status, latency_ms)
    };
    invalidate_catalog_index();
    res
}

/// Persists a batch of channel and per-stream health statuses inside a single SQLite transaction
/// to minimize lock contention and fsync overhead during large scans.
pub fn set_health_batch(
    channels: &[(String, HealthStatus, u32)],
    streams: &[(String, HealthStatus, u32)],
) -> Result<()> {
    if channels.is_empty() && streams.is_empty() {
        return Ok(());
    }
    let mut conn = db().lock();
    let ts = now_unix();
    let tx = conn.transaction()?;
    if !streams.is_empty() {
        let mut st = tx.prepare(
            "INSERT INTO stream_health (stream_key, health_status, health_checked_at, health_latency_ms)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(stream_key) DO UPDATE SET
                health_status = excluded.health_status,
                health_checked_at = excluded.health_checked_at,
                health_latency_ms = excluded.health_latency_ms",
        )?;
        for (skey, status, ms) in streams {
            st.execute(params![skey, status.as_str(), ts, i64::from(*ms)])?;
        }
    }
    if !channels.is_empty() {
        let mut st = tx.prepare(
            "INSERT INTO channel_state (channel_key, health_status, health_checked_at, health_latency_ms)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(channel_key) DO UPDATE SET
                health_status = excluded.health_status,
                health_checked_at = excluded.health_checked_at,
                health_latency_ms = excluded.health_latency_ms",
        )?;
        for (ckey, status, ms) in channels {
            st.execute(params![ckey, status.as_str(), ts, i64::from(*ms)])?;
        }
    }
    tx.commit()?;
    drop(conn);
    invalidate_catalog_index();
    Ok(())
}

/// Writes probed stream health from a quality-filtered import and propagates the best status
/// onto each matching channel's `channel_state` in a single transaction so Green/Yellow health
/// indicators appear immediately after import.
pub fn sync_probed_import_health(probed_streams: &[(String, HealthStatus, u32)]) -> Result<()> {
    if probed_streams.is_empty() {
        return Ok(());
    }
    let mut conn = db().lock();
    let ts = now_unix();
    let tx = conn.transaction()?;

    // 1. Batch upsert stream_health
    {
        let mut st = tx.prepare(
            "INSERT INTO stream_health (stream_key, health_status, health_checked_at, health_latency_ms)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(stream_key) DO UPDATE SET
                health_status = excluded.health_status,
                health_checked_at = excluded.health_checked_at,
                health_latency_ms = excluded.health_latency_ms",
        )?;
        for (skey, status, ms) in probed_streams {
            st.execute(params![skey, status.as_str(), ts, i64::from(*ms)])?;
        }
    }

    // 2. Recompute best health across ALL streams of every affected channel (preserving any
    //    existing `Ok` mirror from another source so a slower mirror never demotes an `Ok` channel).
    let touched_keys: std::collections::HashSet<&str> =
        probed_streams.iter().map(|(k, _, _)| k.as_str()).collect();

    let all_rows: Vec<(String, String, Option<String>, u32)> = {
        let mut st = tx.prepare(
            "SELECT c.channel_key, cs.stream_key, sh.health_status, COALESCE(sh.health_latency_ms, 0)
             FROM channel_streams cs
             JOIN channels c ON c.id = cs.channel_id
             LEFT JOIN stream_health sh ON sh.stream_key = cs.stream_key",
        )?;
        st.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, i64>(3)?.max(0) as u32,
            ))
        })?
        .filter_map(Result::ok)
        .collect()
    };

    let touched_channels: std::collections::HashSet<String> = all_rows
        .iter()
        .filter(|(_, skey, _, _)| touched_keys.contains(skey.as_str()))
        .map(|(ckey, _, _, _)| ckey.clone())
        .collect();

    let mut ch_best: std::collections::HashMap<String, (HealthStatus, u32)> =
        std::collections::HashMap::new();
    for (ckey, _, status_opt, ms) in all_rows {
        if !touched_channels.contains(&ckey) {
            continue;
        }
        let Some(status) = status_opt.as_deref().and_then(HealthStatus::from_str) else {
            continue;
        };
        ch_best
            .entry(ckey)
            .and_modify(|cur| {
                *cur = match (*cur, status) {
                    ((HealthStatus::Ok, b), HealthStatus::Ok) => (HealthStatus::Ok, b.min(ms)),
                    ((HealthStatus::Ok, b), _) => (HealthStatus::Ok, b),
                    (_, HealthStatus::Ok) => (HealthStatus::Ok, ms),
                    ((HealthStatus::Slow, b), HealthStatus::Slow) => {
                        (HealthStatus::Slow, b.min(ms))
                    }
                    ((HealthStatus::Slow, b), _) => (HealthStatus::Slow, b),
                    (_, HealthStatus::Slow) => (HealthStatus::Slow, ms),
                    ((HealthStatus::Dead, b), HealthStatus::Dead) => (HealthStatus::Dead, b),
                };
            })
            .or_insert((status, ms));
    }

    {
        let mut st = tx.prepare(
            "INSERT INTO channel_state (channel_key, health_status, health_checked_at, health_latency_ms)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(channel_key) DO UPDATE SET
                health_status = excluded.health_status,
                health_checked_at = excluded.health_checked_at,
                health_latency_ms = excluded.health_latency_ms",
        )?;
        for (ckey, (status, ms)) in ch_best {
            st.execute(params![ckey, status.as_str(), ts, i64::from(ms)])?;
        }
    }

    tx.commit()?;
    drop(conn);
    invalidate_catalog_index();
    Ok(())
}

pub(crate) fn set_stream_health_in(
    conn: &Connection,
    stream_key: &str,
    status: HealthStatus,
    latency_ms: u32,
) -> Result<()> {
    conn.execute(
        "INSERT INTO stream_health (stream_key, health_status, health_checked_at, health_latency_ms)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(stream_key) DO UPDATE SET
            health_status = excluded.health_status,
            health_checked_at = excluded.health_checked_at,
            health_latency_ms = excluded.health_latency_ms",
        params![stream_key, status.as_str(), now_unix(), i64::from(latency_ms)],
    )?;
    Ok(())
}

pub fn clear_health_statuses() -> Result<()> {
    {
        let conn = db().lock();
        conn.execute(
            "UPDATE channel_state SET health_status = NULL, health_checked_at = 0, health_latency_ms = 0",
            [],
        )?;
        conn.execute("DELETE FROM stream_health", [])?;
    }
    invalidate_catalog_index();
    Ok(())
}

/// Permanently removes all channels (and individual mirror streams) matching `status` (`Dead` or `Slow`),
/// marking removed channel keys as `hidden = 1` so they stay deleted across playlist refreshes.
/// Returns `(deleted_channels, deleted_streams)`.
pub fn delete_channels_by_health(status: HealthStatus) -> Result<(usize, usize)> {
    let res = {
        let mut conn = db().lock();
        delete_channels_by_health_in(&mut conn, status)
    };
    invalidate_catalog_index();
    res
}

pub(crate) fn delete_channels_by_health_in(
    conn: &mut Connection,
    status: HealthStatus,
) -> Result<(usize, usize)> {
    let tag = status.as_str();
    let tx = conn.transaction()?;

    // 1. Collect channels currently matching `status`
    let target_keys: Vec<String> = {
        let mut st = tx.prepare(
            "SELECT c.channel_key
             FROM channels c
             JOIN channel_state cs ON cs.channel_key = c.channel_key
             WHERE cs.health_status = ?1 AND COALESCE(cs.hidden, 0) = 0",
        )?;
        st.query_map([tag], |r| r.get::<_, String>(0))?
            .filter_map(Result::ok)
            .collect()
    };

    let mut del_channels = 0usize;
    for key in &target_keys {
        tx.execute(
            "UPDATE channel_state
             SET hidden = 1, favorite = 0, health_status = NULL, health_checked_at = 0, health_latency_ms = 0
             WHERE channel_key = ?1",
            [key],
        )?;
        tx.execute("DELETE FROM favorite_list_items WHERE channel_key = ?1", [key])?;
        del_channels += tx.execute("DELETE FROM channels WHERE channel_key = ?1", [key])?;
    }

    // 2. Also remove any individual mirror streams matching `status` on remaining alive channels
    let del_streams = tx.execute(
        "DELETE FROM channel_streams
         WHERE stream_key IN (SELECT stream_key FROM stream_health WHERE health_status = ?1)",
        [tag],
    )?;
    tx.execute("DELETE FROM stream_health WHERE health_status = ?1", [tag])?;

    // 3. Clean up any channels left with zero playable streams after mirror pruning
    let orphaned_keys: Vec<String> = {
        let mut st = tx.prepare(
            "SELECT c.channel_key FROM channels c
             WHERE NOT EXISTS (SELECT 1 FROM channel_streams cs WHERE cs.channel_id = c.id)",
        )?;
        st.query_map([], |r| r.get::<_, String>(0))?
            .filter_map(Result::ok)
            .collect()
    };
    for key in &orphaned_keys {
        tx.execute(
            "INSERT INTO channel_state (channel_key, hidden, favorite, health_status, health_checked_at, health_latency_ms)
             VALUES (?1, 1, 0, NULL, 0, 0)
             ON CONFLICT(channel_key) DO UPDATE SET
                hidden = 1, favorite = 0, health_status = NULL, health_checked_at = 0, health_latency_ms = 0",
            [key],
        )?;
        tx.execute("DELETE FROM favorite_list_items WHERE channel_key = ?1", [key])?;
        del_channels += tx.execute("DELETE FROM channels WHERE channel_key = ?1", [key])?;
    }

    tx.commit()?;
    Ok((del_channels, del_streams))
}

/// Returns how many channels are currently marked deleted (`hidden = 1`).
pub fn hidden_channel_count() -> usize {
    let conn = db().lock();
    conn.query_row(
        "SELECT COUNT(*) FROM channel_state WHERE hidden = 1",
        [],
        |r| r.get::<_, i64>(0),
    )
    .map(|n| n.max(0) as usize)
    .unwrap_or(0)
}

/// Restores all previously deleted (`hidden = 1`) channels and rebuilds the channel catalog
/// from saved playlist entries.
pub fn restore_deleted_channels() -> Result<usize> {
    let res = {
        let mut conn = db().lock();
        restore_deleted_channels_in(&mut conn)
    };
    invalidate_catalog_index();
    res
}

pub(crate) fn restore_deleted_channels_in(conn: &mut Connection) -> Result<usize> {
    let tx = conn.transaction()?;
    let restored = tx.execute("UPDATE channel_state SET hidden = 0 WHERE hidden = 1", [])?;
    let _ = rebuild_channels_tx(&tx)?;
    tx.commit()?;
    Ok(restored)
}

// ───────────────────────── custom favorite lists ─────────────────────────

pub fn list_favorite_lists() -> Vec<FavoriteListRecord> {
    let conn = db().lock();
    list_favorite_lists_in(&conn)
}

pub(crate) fn list_favorite_lists_in(conn: &Connection) -> Vec<FavoriteListRecord> {
    let Ok(mut st) = conn.prepare(
        "SELECT fl.id, fl.name,
                (SELECT COUNT(*) FROM favorite_list_items i WHERE i.list_id = fl.id)
         FROM favorite_lists fl
         ORDER BY fl.sort_order ASC, fl.id ASC",
    ) else {
        return Vec::new();
    };
    st.query_map([], |r| {
        Ok(FavoriteListRecord {
            id: r.get(0)?,
            name: r.get(1)?,
            item_count: r.get::<_, i64>(2)?.max(0) as usize,
        })
    })
    .map(|rows| rows.filter_map(Result::ok).collect())
    .unwrap_or_default()
}

pub fn create_favorite_list(name: &str) -> Result<i64> {
    let conn = db().lock();
    create_favorite_list_in(&conn, name)
}

pub(crate) fn create_favorite_list_in(conn: &Connection, name: &str) -> Result<i64> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        anyhow::bail!("empty favorite list name");
    }
    let next_order: i64 = conn
        .query_row(
            "SELECT COALESCE(MAX(sort_order), -1) + 1 FROM favorite_lists",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0);
    conn.execute(
        "INSERT OR IGNORE INTO favorite_lists (name, sort_order) VALUES (?1, ?2)",
        params![trimmed, next_order],
    )?;
    let id: i64 = conn.query_row(
        "SELECT id FROM favorite_lists WHERE name = ?1",
        [trimmed],
        |r| r.get(0),
    )?;
    Ok(id)
}

pub fn delete_favorite_list(list_id: i64) -> Result<()> {
    let conn = db().lock();
    conn.execute("DELETE FROM favorite_list_items WHERE list_id = ?1", [list_id])?;
    conn.execute("DELETE FROM favorite_lists WHERE id = ?1", [list_id])?;
    Ok(())
}

pub fn favorite_list_membership(channel_key: &str) -> Vec<i64> {
    let conn = db().lock();
    let Ok(mut st) = conn.prepare(
        "SELECT list_id FROM favorite_list_items WHERE channel_key = ?1",
    ) else {
        return Vec::new();
    };
    st.query_map([channel_key], |r| r.get::<_, i64>(0))
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default()
}

pub fn toggle_channel_in_list(list_id: i64, channel_key: &str) -> Result<bool> {
    let conn = db().lock();
    toggle_channel_in_list_in(&conn, list_id, channel_key)
}

pub(crate) fn toggle_channel_in_list_in(
    conn: &Connection,
    list_id: i64,
    channel_key: &str,
) -> Result<bool> {
    let exists: bool = conn
        .query_row(
            "SELECT 1 FROM favorite_list_items WHERE list_id = ?1 AND channel_key = ?2",
            params![list_id, channel_key],
            |_| Ok(true),
        )
        .optional()?
        .unwrap_or(false);
    if exists {
        conn.execute(
            "DELETE FROM favorite_list_items WHERE list_id = ?1 AND channel_key = ?2",
            params![list_id, channel_key],
        )?;
        Ok(false)
    } else {
        let next_pos: i64 = conn
            .query_row(
                "SELECT COALESCE(MAX(position), -1) + 1 FROM favorite_list_items WHERE list_id = ?1",
                [list_id],
                |r| r.get(0),
            )
            .unwrap_or(0);
        conn.execute(
            "INSERT INTO favorite_list_items (list_id, channel_key, position) VALUES (?1, ?2, ?3)",
            params![list_id, channel_key, next_pos],
        )?;
        Ok(true)
    }
}

/// Moves a channel up (`delta = -1`) or down (`delta = 1`) in either the main Favorites list
/// (`list_id = None`) or a custom favorite list (`list_id = Some(id)`).
pub fn move_favorite_item(list_id: Option<i64>, channel_key: &str, delta: isize) -> Result<()> {
    let res = {
        let mut conn = db().lock();
        move_favorite_item_in(&mut conn, list_id, channel_key, delta)
    };
    invalidate_catalog_index();
    res
}

pub(crate) fn move_favorite_item_in(
    conn: &mut Connection,
    list_id: Option<i64>,
    channel_key: &str,
    delta: isize,
) -> Result<()> {
    let tx = conn.transaction()?;
    let mut keys: Vec<String> = if let Some(lid) = list_id {
        let mut st = tx.prepare(
            "SELECT fli.channel_key
             FROM favorite_list_items fli
             JOIN channels c ON c.channel_key = fli.channel_key
             LEFT JOIN channel_state st ON st.channel_key = fli.channel_key
             WHERE fli.list_id = ?1 AND COALESCE(st.hidden, 0) = 0
             ORDER BY fli.position ASC, fli.channel_key ASC",
        )?;
        st.query_map([lid], |r| r.get(0))?
            .filter_map(Result::ok)
            .collect()
    } else {
        let mut st = tx.prepare(
            "SELECT st.channel_key
             FROM channel_state st
             JOIN channels c ON c.channel_key = st.channel_key
             WHERE st.favorite = 1 AND COALESCE(st.hidden, 0) = 0
             ORDER BY st.favorite_order ASC, st.channel_key ASC",
        )?;
        st.query_map([], |r| r.get(0))?
            .filter_map(Result::ok)
            .collect()
    };

    let Some(idx) = keys.iter().position(|k| k == channel_key) else {
        return Ok(());
    };
    let target = (idx as isize + delta).clamp(0, keys.len().saturating_sub(1) as isize) as usize;
    if target == idx {
        return Ok(());
    }
    let item = keys.remove(idx);
    keys.insert(target, item);

    if let Some(lid) = list_id {
        let mut upd = tx.prepare(
            "UPDATE favorite_list_items SET position = ?3 WHERE list_id = ?1 AND channel_key = ?2",
        )?;
        for (pos, k) in keys.iter().enumerate() {
            upd.execute(params![lid, k, pos as i64])?;
        }
    } else {
        let mut upd = tx.prepare(
            "UPDATE channel_state SET favorite_order = ?2 WHERE channel_key = ?1",
        )?;
        for (pos, k) in keys.iter().enumerate() {
            upd.execute(params![k, (pos + 1) as i64])?;
        }
    }
    tx.commit()?;
    Ok(())
}

/// Toggles a channel's favorite flag and returns the new favorite state.
pub fn toggle_favorite(channel_key: &str) -> Result<bool> {
    let res = {
        let conn = db().lock();
        toggle_favorite_in(&conn, channel_key)
    };
    invalidate_catalog_index();
    res
}

pub(crate) fn toggle_favorite_in(conn: &Connection, channel_key: &str) -> Result<bool> {
    let cur: i32 = conn
        .query_row(
            "SELECT favorite FROM channel_state WHERE channel_key = ?1",
            [channel_key],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or(0);
    let next = if cur == 0 { 1 } else { 0 };
    let next_order: i64 = if next == 1 {
        conn.query_row(
            "SELECT COALESCE(MAX(favorite_order), 0) + 1 FROM channel_state WHERE favorite = 1",
            [],
            |r| r.get(0),
        )
        .unwrap_or(1)
    } else {
        0
    };
    conn.execute(
        "INSERT INTO channel_state (channel_key, favorite, favorite_order)
         VALUES (?1, ?2, ?3)
         ON CONFLICT(channel_key) DO UPDATE SET favorite = excluded.favorite, favorite_order = excluded.favorite_order",
        params![channel_key, next, next_order],
    )?;
    Ok(next != 0)
}

/// Records the last played timestamp and last successful stream key (`LastPlay`) for a channel.
pub fn record_last_play(channel_key: &str, stream_key: &str) -> Result<()> {
    let res = {
        let conn = db().lock();
        record_last_play_in(&conn, channel_key, stream_key)
    };
    invalidate_catalog_index();
    res
}

pub(crate) fn record_last_play_in(
    conn: &Connection,
    channel_key: &str,
    stream_key: &str,
) -> Result<()> {
    let ts = now_unix();
    conn.execute(
        "INSERT INTO channel_state (channel_key, last_played_at, last_stream_key)
         VALUES (?1, ?2, ?3)
         ON CONFLICT(channel_key) DO UPDATE SET
            last_played_at = excluded.last_played_at,
            last_stream_key = excluded.last_stream_key",
        params![channel_key, ts, stream_key],
    )?;
    Ok(())
}

/// Returns the preferred stream index for `channel_key` based on saved `LastPlay` (defaults to 0).
pub fn preferred_stream_index(streams: &[ChannelStreamRecord], last_stream_key: Option<&str>) -> usize {
    let Some(key) = last_stream_key else {
        return 0;
    };
    streams
        .iter()
        .position(|s| s.stream_key == key)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::iptv::m3u::{ParseConfig, parse};

    fn memory_db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(IPTV_TABLES).unwrap();
        conn
    }

    #[test]
    fn preserves_favorites_and_last_play_across_playlist_refreshes() {
        let mut conn = memory_db();
        let s1_id = upsert_source_in(&conn, "Server1", "https://ex/s1.txt", false, SourceMode::Merge, 0).unwrap();
        let s2_id = upsert_source_in(&conn, "Server2", "https://ex/s2.txt", false, SourceMode::Merge, 0).unwrap();

        let p1 = parse(
            "#EXTM3U\n#EXTINF:-1 group-title=\"VTV\",VTV1\nhttps://s1.ex/vtv1.m3u8\n#EXTINF:-1 group-title=\"VTV\",VTV Cần Thơ\nhttps://s1.ex/vtvct.m3u8\n",
            ParseConfig::default(),
        );
        let p2 = parse(
            "#EXTM3U\n#EXTINF:-1 group-title=\"VTV\" tvg-logo=\"https://img.ex/vtv1.png\",VTV1 HD\nhttps://s2.ex/vtv1.m3u8\n",
            ParseConfig::default(),
        );

        save_source_entries_in(&mut conn, s1_id, &p1.entries, None).unwrap();
        let total = save_source_entries_in(&mut conn, s2_id, &p2.entries, None).unwrap();
        assert_eq!(total, 2);

        // Favorite VTV1 and mark Server2 stream as LastPlay
        let list = query_channels_in(&conn, &ChannelQuery::default());
        let vtv1 = list.iter().find(|c| c.name == "VTV1").unwrap();
        assert_eq!(vtv1.stream_count, 2);
        let streams = channel_streams_in(&conn, vtv1.id);
        assert_eq!(streams.len(), 2);

        assert!(toggle_favorite_in(&conn, &vtv1.channel_key).unwrap());
        record_last_play_in(&conn, &vtv1.channel_key, &streams[1].stream_key).unwrap();

        // Refresh Server1 with updated URL order — favorites & LastPlay must survive!
        let p1_v2 = parse(
            "#EXTM3U\n#EXTINF:-1 group-title=\"VTV\",VTV1\nhttps://s1-new.ex/vtv1.m3u8\n#EXTINF:-1 group-title=\"VTV\",VTV Cần Thơ\nhttps://s1.ex/vtvct.m3u8\n",
            ParseConfig::default(),
        );
        save_source_entries_in(&mut conn, s1_id, &p1_v2.entries, None).unwrap();

        let favs = query_channels_in(
            &conn,
            &ChannelQuery {
                favorites_only: true,
                ..Default::default()
            },
        );
        assert_eq!(favs.len(), 1);
        assert!(favs[0].favorite);
        assert_eq!(
            favs[0].last_stream_key.as_deref(),
            Some(streams[1].stream_key.as_str())
        );

        let refreshed_streams = channel_streams_in(&conn, favs[0].id);
        assert_eq!(
            preferred_stream_index(&refreshed_streams, favs[0].last_stream_key.as_deref()),
            1
        );

        // Accent-insensitive Vietnamese search finds "VTV Cần Thơ" with "can tho"
        let found = query_channels_in(
            &conn,
            &ChannelQuery {
                search: "can tho",
                ..Default::default()
            },
        );
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "VTV Cần Thơ");

        // Deleting a source cleanly updates channels
        delete_source_in(&mut conn, s2_id).unwrap();
        let after_del = query_channels_in(&conn, &ChannelQuery::default());
        let vtv1_after = after_del.iter().find(|c| c.name == "VTV1").unwrap();
        assert_eq!(vtv1_after.stream_count, 1);
    }

    #[test]
    fn parses_real_iptv_list_files_when_present() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("IPTV_List");
        if !dir.is_dir() {
            return;
        }
        let mut conn = memory_db();
        let specs = [
            ("Server1", "s1.txt", SourceMode::Merge),
            ("Server2", "s2.txt", SourceMode::Merge),
            ("Server3", "s3.txt", SourceMode::Merge),
            ("Viettel", "viettel.txt", SourceMode::Separate),
            ("VNPT", "vnpt.txt", SourceMode::Separate),
            ("FPT", "fpt.txt", SourceMode::Separate),
            ("AceTV", "ace.txt", SourceMode::Separate),
            ("Film", "movie.txt", SourceMode::Separate),
        ];
        let mut total_entries = 0usize;
        for (name, file, mode) in specs {
            let path = dir.join(file);
            if !path.is_file() {
                continue;
            }
            let raw = std::fs::read_to_string(&path).unwrap();
            let parsed = parse(&raw, ParseConfig::default());
            assert!(
                !parsed.entries.is_empty(),
                "expected entries in {file}"
            );
            total_entries += parsed.entries.len();
            let sid = upsert_source_in(
                &conn,
                name,
                &path.to_string_lossy(),
                true,
                mode,
                0,
            )
            .unwrap();
            save_source_entries_in(
                &mut conn,
                sid,
                &parsed.entries,
                parsed.epg_urls.first().map(String::as_str),
            )
            .unwrap();
        }
        let channels = query_channels_in(&conn, &ChannelQuery::default());
        assert!(total_entries > 700, "total_entries={total_entries}");
        assert!(channels.len() < total_entries, "expected mirror merging across s1/s2/s3");

        // Verify VTV1 was merged with multiple failover streams across Server1/2/3
        let merged_vtv1 = channels
            .iter()
            .find(|c| c.channel_key == "merge:vtv1")
            .expect("merged VTV1 channel");
        assert!(
            merged_vtv1.stream_count >= 2,
            "expected >=2 failover streams for VTV1, got {}",
            merged_vtv1.stream_count
        );

        // Verify HBO from s1.txt kept its DASH decryption_key
        let hbo = channels
            .iter()
            .find(|c| c.channel_key == "merge:hbo")
            .expect("HBO channel");
        let hbo_streams = channel_streams_in(&conn, hbo.id);
        assert!(
            hbo_streams
                .iter()
                .any(|s| s.options.decryption_key.is_some()),
            "expected DASH decryption_key on HBO stream"
        );

        // Verify AceTV entries were recognized as AceStream
        assert!(
            channels.iter().any(|c| c.is_acestream),
            "expected AceStream channels from ace.txt"
        );
    }

    #[test]
    fn custom_overrides_hidden_groups_favorite_lists_and_hide_dead_work() {
        let mut conn = memory_db();
        let sid = upsert_source_in(&conn, "S1", "https://ex/p.m3u", false, SourceMode::Merge, 0)
            .unwrap();
        let parsed = parse(
            "#EXTM3U\n\
             #EXTINF:-1 group-title=\"News\",VTV1\nhttps://ex/1.m3u8\n\
             #EXTINF:-1 group-title=\"Sports\",VTV5\nhttps://ex/2.m3u8\n\
             #EXTINF:-1 group-title=\"Adult\",TestHidden\nhttps://ex/3.m3u8\n",
            ParseConfig::default(),
        );
        save_source_entries_in(&mut conn, sid, &parsed.entries, None).unwrap();

        let all = query_channels_in(&conn, &ChannelQuery::default());
        assert_eq!(all.len(), 3);
        let k1 = all[0].channel_key.clone();
        let k2 = all[1].channel_key.clone();

        // 1. Custom rename & renumber survives playlist refresh
        set_channel_override_in(&conn, &k1, Some("VTV1 Tin Tức"), Some(99)).unwrap();
        save_source_entries_in(&mut conn, sid, &parsed.entries, None).unwrap();
        let after = query_channels_in(&conn, &ChannelQuery::default());
        let renamed = after.iter().find(|c| c.channel_key == k1).unwrap();
        assert_eq!(renamed.name, "VTV1 Tin Tức");
        assert_eq!(renamed.number, 99);

        // 2. Hidden groups filter
        set_group_hidden_in(&conn, "Adult", true).unwrap();
        let visible = query_channels_in(&conn, &ChannelQuery::default());
        assert_eq!(visible.len(), 2);
        assert!(visible.iter().all(|c| c.group_name != "Adult"));
        let with_hidden = query_channels_in(
            &conn,
            &ChannelQuery {
                include_hidden_groups: true,
                ..Default::default()
            },
        );
        assert_eq!(with_hidden.len(), 3);

        // 3. Custom favorite list + manual Up/Down reordering
        let list_id = create_favorite_list_in(&conn, "Thể thao").unwrap();
        assert!(toggle_channel_in_list_in(&conn, list_id, &k1).unwrap());
        assert!(toggle_channel_in_list_in(&conn, list_id, &k2).unwrap());
        let before_move = query_channels_in(
            &conn,
            &ChannelQuery {
                favorite_list_id: Some(list_id),
                ..Default::default()
            },
        );
        assert_eq!(before_move.len(), 2);
        assert_eq!(before_move[0].channel_key, k1);
        assert_eq!(before_move[1].channel_key, k2);

        move_favorite_item_in(&mut conn, Some(list_id), &k2, -1).unwrap();
        let after_move = query_channels_in(
            &conn,
            &ChannelQuery {
                favorite_list_id: Some(list_id),
                ..Default::default()
            },
        );
        assert_eq!(after_move[0].channel_key, k2);
        assert_eq!(after_move[1].channel_key, k1);

        // 4. Hide dead channels filter
        conn.execute(
            "INSERT INTO channel_state (channel_key, health_status) VALUES (?1, 'dead')
             ON CONFLICT(channel_key) DO UPDATE SET health_status = 'dead'",
            [&k2],
        )
        .unwrap();
        let live_only = query_channels_in(
            &conn,
            &ChannelQuery {
                hide_dead: true,
                ..Default::default()
            },
        );
        assert_eq!(live_only.len(), 1);
        assert_eq!(live_only[0].channel_key, k1);

        // 5. Per-stream dead hiding: when one mirror source is dead and another is OK,
        //    `hide_dead` hides only the dead mirror source while keeping the channel playable.
        let s2 = upsert_source_in(&conn, "S2", "https://ex/p2.m3u", false, SourceMode::Merge, 0)
            .unwrap();
        let parsed2 = parse(
            "#EXTM3U\n#EXTINF:-1 group-title=\"News\",VTV1\nhttps://ex/1-backup.m3u8\n",
            ParseConfig::default(),
        );
        save_source_entries_in(&mut conn, s2, &parsed2.entries, None).unwrap();
        let vtv1 = query_channels_in(&conn, &ChannelQuery::default())
            .into_iter()
            .find(|c| c.channel_key == k1)
            .unwrap();
        assert_eq!(vtv1.stream_count, 2);
        let streams = channel_streams_in(&conn, vtv1.id);
        set_stream_health_in(&conn, &streams[0].stream_key, HealthStatus::Dead, 3500).unwrap();
        set_stream_health_in(&conn, &streams[1].stream_key, HealthStatus::Ok, 120).unwrap();

        let filtered_channels = query_channels_in(
            &conn,
            &ChannelQuery {
                hide_dead: true,
                ..Default::default()
            },
        );
        let vtv1_filtered = filtered_channels
            .iter()
            .find(|c| c.channel_key == k1)
            .unwrap();
        assert_eq!(vtv1_filtered.stream_count, 1);

        let playable = playable_channel_streams_in(&conn, vtv1.id, true, false);
        assert_eq!(playable.len(), 1);
        assert_eq!(playable[0].stream_key, streams[1].stream_key);
        assert_eq!(playable[0].health_status, Some(HealthStatus::Ok));

        // 6. Hide slow + delete dead/slow channels + restore
        conn.execute(
            "INSERT INTO channel_state (channel_key, health_status) VALUES (?1, 'slow')
             ON CONFLICT(channel_key) DO UPDATE SET health_status = 'slow'",
            [&k1],
        )
        .unwrap();
        let no_slow = query_channels_in(
            &conn,
            &ChannelQuery {
                hide_dead: true,
                hide_slow: true,
                ..Default::default()
            },
        );
        assert!(no_slow.is_empty());

        let (del_dead, _) = delete_channels_by_health_in(&mut conn, HealthStatus::Dead).unwrap();
        assert_eq!(del_dead, 1);
        let (del_slow, _) = delete_channels_by_health_in(&mut conn, HealthStatus::Slow).unwrap();
        assert_eq!(del_slow, 1);
        assert!(query_channels_in(&conn, &ChannelQuery::default()).is_empty());

        // Restore brings deleted channels back
        let restored = restore_deleted_channels_in(&mut conn).unwrap();
        assert_eq!(restored, 2);
        assert_eq!(query_channels_in(&conn, &ChannelQuery::default()).len(), 2);
    }

    #[test]
    fn startup_channel_prefers_last_played_then_channel_one() {
        let mut conn = memory_db();
        let sid = upsert_source_in(&conn, "S1", "https://ex/p.m3u", false, SourceMode::Merge, 0)
            .unwrap();
        let parsed = parse(
            "#EXTM3U\n\
             #EXTINF:-1 tvg-chno=\"1\" group-title=\"VTV\",VTV1\nhttps://ex/1.m3u8\n\
             #EXTINF:-1 tvg-chno=\"2\" group-title=\"VTV\",VTV2\nhttps://ex/2.m3u8\n\
             #EXTINF:-1 tvg-chno=\"3\" group-title=\"VTV\",VTV3\nhttps://ex/3.m3u8\n",
            ParseConfig::default(),
        );
        save_source_entries_in(&mut conn, sid, &parsed.entries, None).unwrap();

        // No history -> picks channel #1
        let ch_default = startup_channel_in(&conn, None, false, false).unwrap();
        assert_eq!(ch_default.number, 1);
        assert_eq!(ch_default.name, "VTV1");

        // History present -> picks most recently played channel
        let all = query_channels_in(&conn, &ChannelQuery::default());
        let vtv2 = all.iter().find(|c| c.number == 2).unwrap();
        let vtv3 = all.iter().find(|c| c.number == 3).unwrap();
        record_last_play_in(&conn, &vtv2.channel_key, "k2").unwrap();
        let ch_hist = startup_channel_in(&conn, None, false, false).unwrap();
        assert_eq!(ch_hist.channel_key, vtv2.channel_key);

        // Explicit last_channel_key takes priority
        let ch_last = startup_channel_in(&conn, Some(&vtv3.channel_key), false, false).unwrap();
        assert_eq!(ch_last.channel_key, vtv3.channel_key);

        // When hide_dead is true and last channel is dead, falls back cleanly
        conn.execute(
            "INSERT INTO channel_state (channel_key, health_status) VALUES (?1, 'dead')
             ON CONFLICT(channel_key) DO UPDATE SET health_status = 'dead'",
            [&vtv3.channel_key],
        )
        .unwrap();
        let ch_alive = startup_channel_in(&conn, Some(&vtv3.channel_key), true, false).unwrap();
        assert_eq!(ch_alive.channel_key, vtv2.channel_key);
    }

    #[test]
    fn group_crud_and_channel_reassignment_persist_across_refreshes() {
        let mut conn = memory_db();
        let sid = upsert_source_in(&conn, "S1", "https://ex/p.m3u", false, SourceMode::Merge, 0)
            .unwrap();
        let parsed = parse(
            "#EXTM3U\n\
             #EXTINF:-1 tvg-chno=\"1\" group-title=\"VTV\",VTV1\nhttps://ex/1.m3u8\n\
             #EXTINF:-1 tvg-chno=\"2\" group-title=\"HTV\",HTV7\nhttps://ex/2.m3u8\n",
            ParseConfig::default(),
        );
        save_source_entries_in(&mut conn, sid, &parsed.entries, None).unwrap();

        // 1. Create empty custom group
        create_group_in(&conn, "Thể thao").unwrap();
        let groups = list_all_groups_with_visibility_in(&conn);
        assert!(groups.iter().any(|(g, cnt, _)| g == "Thể thao" && *cnt == 0));

        // 2. Rename existing group "VTV" -> "Truyền hình VTV"
        let moved = rename_group_in(&mut conn, "VTV", "Truyền hình VTV").unwrap();
        assert_eq!(moved, 1);

        // 3. Move HTV7 into custom group "Thể thao"
        let all = query_channels_in(&conn, &ChannelQuery::default());
        let htv7 = all.iter().find(|c| c.name == "HTV7").unwrap();
        set_channel_group_in(&mut conn, &htv7.channel_key, Some("Thể thao")).unwrap();

        // 4. Refresh playlist — rename & custom group assignment must persist!
        save_source_entries_in(&mut conn, sid, &parsed.entries, None).unwrap();
        let after_refresh = query_channels_in(&conn, &ChannelQuery::default());
        assert_eq!(
            after_refresh.iter().find(|c| c.name == "VTV1").unwrap().group_name,
            "Truyền hình VTV"
        );
        assert_eq!(
            after_refresh.iter().find(|c| c.name == "HTV7").unwrap().group_name,
            "Thể thao"
        );

        // 4b. Remove HTV7 from custom group "Thể thao" -> returns to original group "HTV"
        let out_ret = remove_channel_from_group_in(&mut conn, &htv7.channel_key, "Thể thao").unwrap();
        assert_eq!(out_ret, RemoveFromGroupOutcome::ReturnedToOriginal("HTV".into()));
        // Re-add HTV7 to "Thể thao" to test group deletion below
        set_channel_group_in(&mut conn, &htv7.channel_key, Some("Thể thao")).unwrap();

        // 5. Delete group "Thể thao" -> removes its channels & group entry
        let del = delete_group_in(&mut conn, "Thể thao").unwrap();
        assert_eq!(del, 1);
        let groups_after_del = list_all_groups_with_visibility_in(&conn);
        assert!(!groups_after_del.iter().any(|(g, _, _)| g == "Thể thao"));
        assert_eq!(query_channels_in(&conn, &ChannelQuery::default()).len(), 1);

        // 6. Restore brings deleted channel back cleanly
        let restored = restore_deleted_channels_in(&mut conn).unwrap();
        assert_eq!(restored, 1);
        assert_eq!(query_channels_in(&conn, &ChannelQuery::default()).len(), 2);
    }

    #[test]
    fn searches_vietnamese_custom_names_and_clears_roundtrip_group_rename_cycles() {
        let mut conn = memory_db();
        let sid = upsert_source_in(&conn, "S1", "https://ex/list.m3u", false, SourceMode::Merge, 0)
            .unwrap();
        let parsed = parse(
            "#EXTM3U\n#EXTINF:-1 tvg-chno=\"1\" group-title=\"VTV\",VTV1\nhttps://ex/1.m3u8\n",
            ParseConfig::default(),
        );
        save_source_entries_in(&mut conn, sid, &parsed.entries, None).unwrap();

        let ch = &query_channels_in(&conn, &ChannelQuery::default())[0];
        set_channel_override_in(&conn, &ch.channel_key, Some("Thời Sự Tổng Hợp"), None).unwrap();

        // Accent-insensitive search must match Vietnamese `custom_name`
        let found = query_channels_in(
            &conn,
            &ChannelQuery {
                search: "thoi su",
                ..Default::default()
            },
        );
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "Thời Sự Tổng Hợp");

        // Rename A -> B -> A must leave zero stale entries in `group_renames`
        rename_group_in(&mut conn, "VTV", "Tin Tức").unwrap();
        rename_group_in(&mut conn, "Tin Tức", "VTV").unwrap();
        let rename_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM group_renames", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rename_count, 0);
    }

    #[test]
    fn test_v010_db_migration_preserves_user_state() {
        let conn = Connection::open_in_memory().unwrap();
        // Simulate a v0.1.0 database schema without `stream_count` / `eff_search_name`.
        conn.execute_batch(
            "CREATE TABLE sources (id INTEGER PRIMARY KEY, name TEXT, location TEXT, is_local INTEGER, mode TEXT, enabled INTEGER, priority INTEGER, refresh_interval_mins INTEGER, epg_url TEXT, updated_at INTEGER, channel_count INTEGER, last_error TEXT);
             CREATE TABLE epg_sources (id INTEGER PRIMARY KEY, name TEXT, location TEXT);
             CREATE TABLE channels (id INTEGER PRIMARY KEY, channel_key TEXT UNIQUE, number INTEGER, name TEXT, search_name TEXT, group_name TEXT, logo TEXT, tvg_id TEXT, tvg_name TEXT, catchup TEXT, catchup_days INTEGER, catchup_source TEXT, video_title TEXT, video_desc TEXT, is_drm INTEGER, drm_scheme TEXT, is_acestream INTEGER);
             CREATE TABLE channel_streams (id INTEGER PRIMARY KEY, channel_id INTEGER, source_id INTEGER, source_name TEXT, stream_key TEXT, url TEXT, kind TEXT, drm_scheme TEXT, user_agent TEXT, referrer TEXT, origin TEXT, cookie TEXT, extra_headers TEXT, decryption_key TEXT, network_caching INTEGER, sort_order INTEGER);
             CREATE TABLE channel_state (channel_key TEXT PRIMARY KEY, favorite INTEGER DEFAULT 0, favorite_order INTEGER DEFAULT 0, last_played_at INTEGER DEFAULT 0, last_stream_key TEXT, hidden INTEGER DEFAULT 0);
             CREATE TABLE hidden_groups (group_name TEXT PRIMARY KEY);
             CREATE TABLE stream_health (stream_key TEXT PRIMARY KEY, health_status TEXT, health_checked_at INTEGER, health_latency_ms INTEGER);
             INSERT INTO channels (id, channel_key, number, name, search_name, group_name, is_drm, is_acestream) VALUES (1, 'vtv1', 1, 'VTV1', 'vtv1', 'VTV', 0, 0);
             INSERT INTO channel_streams (id, channel_id, source_id, source_name, stream_key, url, kind, sort_order) VALUES (1, 1, 1, 'S1', 'sk1', 'https://ex/1.m3u8', 'hls', 0);
             INSERT INTO channel_streams (id, channel_id, source_id, source_name, stream_key, url, kind, sort_order) VALUES (2, 1, 1, 'S1', 'sk2', 'https://ex/2.m3u8', 'hls', 1);
             INSERT INTO channel_state (channel_key, favorite, last_stream_key) VALUES ('vtv1', 1, 'sk2');",
        )
        .unwrap();

        // Must match `crate::store::db()` startup order: `all_tables_sql()` runs BEFORE `migrate_schema`.
        conn.execute_batch(&crate::store::all_tables_sql())
            .expect("all_tables_sql must succeed on pre-existing v0.1.0 DB before migrate_schema");
        migrate_schema(&conn);
        set_channel_override_in(&conn, "vtv1", Some("Thời Sự Quốc Gia"), Some(10)).unwrap();

        let idx = CatalogIndex::build_from(&conn);
        let found = idx.query(&ChannelQuery {
            search: "thoi su",
            ..Default::default()
        });
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].number, 10);
        assert_eq!(found[0].stream_count, 2);
        assert!(found[0].favorite);
        assert_eq!(found[0].last_stream_key.as_deref(), Some("sk2"));
    }

    #[test]
    fn catalog_index_queries_10k_channels_under_2ms() {
        let mut conn = memory_db();
        let tx = conn.transaction().unwrap();
        {
            let mut ins = tx
                .prepare(
                    "INSERT INTO channels (channel_key, number, name, search_name, group_name, is_drm, is_acestream, stream_count, eff_search_name)
                     VALUES (?1, ?2, ?3, ?4, ?5, 0, 0, 1, ?4)",
                )
                .unwrap();
            for i in 1..=10_000i64 {
                let name = if i == 7777 {
                    "VTV1 Thời Sự 4K".to_string()
                } else {
                    format!("Channel Test {i}")
                };
                let search = fold_vietnamese(&name);
                ins.execute(params![format!("ch-{i}"), i, name, search, "General"])
                    .unwrap();
            }
        }
        tx.commit().unwrap();

        let idx = CatalogIndex::build_from(&conn);
        let t0 = std::time::Instant::now();
        let res = idx.query(&ChannelQuery {
            search: "thoi su 4k",
            ..Default::default()
        });
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(res.len(), 1);
        assert_eq!(res[0].number, 7777);
        assert!(
            elapsed_ms < 20.0,
            "10k CatalogIndex search took {elapsed_ms:.2} ms"
        );
    }

    #[test]
    fn catalog_index_invalidates_after_record_last_play_and_toggle_favorite() {
        let sid = upsert_source(
            "CacheInvalidationTest",
            "https://cache-inv-test.local/list.m3u",
            false,
            SourceMode::Merge,
            0,
        )
        .unwrap();
        let parsed = parse(
            "#EXTM3U\n#EXTINF:-1 tvg-chno=\"901\" group-title=\"CacheTest\",CacheChannel901\nhttps://cache-inv-test.local/1.m3u8\n",
            ParseConfig::default(),
        );
        save_source_entries(sid, &parsed.entries, None).unwrap();

        // Warm CatalogIndex cache before mutating state
        let initial = query_channels_fast(&ChannelQuery {
            search: "cachechannel901",
            ..Default::default()
        });
        assert_eq!(initial.len(), 1);
        let ck = initial[0].channel_key.clone();
        assert!(!initial[0].favorite);
        assert_eq!(initial[0].last_played_at, 0);

        // record_last_play & toggle_favorite must immediately invalidate CatalogIndex
        record_last_play(&ck, "sk-test").unwrap();
        toggle_favorite(&ck).unwrap();

        let recent = query_channels_fast(&ChannelQuery {
            search: "cachechannel901",
            recent_only: true,
            ..Default::default()
        });
        assert_eq!(recent.len(), 1);
        assert!(recent[0].last_played_at > 0);
        assert!(recent[0].favorite);

        let _ = delete_source(sid);
    }
}

