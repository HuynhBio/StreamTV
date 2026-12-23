//! SQLite persistence for IPTV sources, aggregated channels, failover streams, and user state (`LastPlay`, favorites, history).
use super::health::HealthStatus;
use super::m3u::{DrmScheme, ParsedEntry, StreamKind, StreamOptions};
use super::merge::{SourceBatch, SourceMode, aggregate, fold_vietnamese};
use crate::player::controller::StreamHeaders;
use crate::store::db;
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};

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
    is_acestream INTEGER NOT NULL DEFAULT 0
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
    health_status TEXT,
    health_checked_at INTEGER NOT NULL DEFAULT 0,
    health_latency_ms INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS hidden_groups (
    group_name TEXT PRIMARY KEY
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
        "ALTER TABLE channel_state ADD COLUMN health_status TEXT",
        "ALTER TABLE channel_state ADD COLUMN health_checked_at INTEGER NOT NULL DEFAULT 0",
        "ALTER TABLE channel_state ADD COLUMN health_latency_ms INTEGER NOT NULL DEFAULT 0",
        "ALTER TABLE sources ADD COLUMN stored_path TEXT",
        "ALTER TABLE epg_sources ADD COLUMN stored_path TEXT",
    ] {
        let _ = conn.execute(stmt, []);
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
    let mut conn = db().lock();
    save_source_entries_in(&mut conn, source_id, entries, epg_url)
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
    let mut conn = db().lock();
    let tx = conn.transaction()?;
    tx.execute(
        "UPDATE sources SET enabled = ?2 WHERE id = ?1",
        params![source_id, enabled as i32],
    )?;
    let total = rebuild_channels_tx(&tx)?;
    tx.commit()?;
    Ok(total)
}

pub fn set_source_mode(source_id: i64, mode: SourceMode) -> Result<usize> {
    let mut conn = db().lock();
    let tx = conn.transaction()?;
    tx.execute(
        "UPDATE sources SET mode = ?2 WHERE id = ?1",
        params![source_id, mode.as_str()],
    )?;
    let total = rebuild_channels_tx(&tx)?;
    tx.commit()?;
    Ok(total)
}

pub fn update_source_meta(
    source_id: i64,
    name: &str,
    location: &str,
    mode: SourceMode,
) -> Result<usize> {
    let mut conn = db().lock();
    let tx = conn.transaction()?;
    tx.execute(
        "UPDATE sources SET name = ?2, location = ?3, mode = ?4 WHERE id = ?1",
        params![source_id, name.trim(), location.trim(), mode.as_str()],
    )?;
    let total = rebuild_channels_tx(&tx)?;
    tx.commit()?;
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

    tx.execute("DELETE FROM channel_streams", [])?;
    tx.execute("DELETE FROM channels", [])?;

    let mut ins_ch = tx.prepare(
        "INSERT INTO channels (
            channel_key, number, name, search_name, group_name, logo, tvg_id, tvg_name,
            catchup, catchup_days, catchup_source, video_title, video_desc,
            is_drm, drm_scheme, is_acestream
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
    )?;
    let mut ins_st = tx.prepare(
        "INSERT INTO channel_streams (
            channel_id, source_id, source_name, stream_key, url, kind, drm_scheme,
            user_agent, referrer, origin, cookie, extra_headers, decryption_key,
            network_caching, sort_order
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
    )?;

    for ch in &aggregated {
        ins_ch.execute(params![
            ch.channel_key,
            ch.number as i64,
            ch.name,
            ch.search_name,
            ch.group_name,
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

    let stream_count_expr = if q.hide_dead {
        "(SELECT COUNT(*) FROM channel_streams s
          LEFT JOIN stream_health sh ON sh.stream_key = s.stream_key
          WHERE s.channel_id = c.id AND COALESCE(sh.health_status, '') != 'dead') AS stream_count"
    } else {
        "(SELECT COUNT(*) FROM channel_streams s WHERE s.channel_id = c.id) AS stream_count"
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
                " AND (c.search_name LIKE ?{p_like} OR LOWER(COALESCE(st.custom_name, '')) LIKE ?{p_like} OR COALESCE(NULLIF(st.custom_number, 0), c.number) = ?{p_num})"
            ));
        } else {
            sql.push_str(&format!(
                " AND (c.search_name LIKE ?{p_like} OR LOWER(COALESCE(st.custom_name, '')) LIKE ?{p_like})"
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

    let Ok(mut stmt) = conn.prepare(&sql) else {
        return Vec::new();
    };
    stmt.query_map(rusqlite::params_from_iter(params_vec), row_to_channel)
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default()
}

/// Returns all ordered failover streams for `channel_id` (including any marked dead).
pub fn channel_streams(channel_id: i64) -> Vec<ChannelStreamRecord> {
    let conn = db().lock();
    channel_streams_in(&conn, channel_id)
}

/// Returns playable failover streams for `channel_id`, hiding dead sources when `hide_dead_channels`
/// is enabled (falling back to all streams only if every single stream was marked dead).
pub fn playable_channel_streams(channel_id: i64) -> Vec<ChannelStreamRecord> {
    let hide_dead = crate::store::settings_snapshot().hide_dead_channels;
    let conn = db().lock();
    playable_channel_streams_in(&conn, channel_id, hide_dead)
}

pub(crate) fn playable_channel_streams_in(
    conn: &Connection,
    channel_id: i64,
    hide_dead: bool,
) -> Vec<ChannelStreamRecord> {
    let all = channel_streams_in(conn, channel_id);
    if !hide_dead {
        return all;
    }
    let alive: Vec<ChannelStreamRecord> = all
        .iter()
        .filter(|s| s.health_status != Some(HealthStatus::Dead))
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

/// Lists all visible channel groups and their channel counts.
pub fn list_groups() -> Vec<(String, usize)> {
    let conn = db().lock();
    let Ok(mut stmt) = conn.prepare(
        "SELECT group_name, COUNT(*)
         FROM channels
         WHERE group_name NOT IN (SELECT group_name FROM hidden_groups)
         GROUP BY group_name
         ORDER BY MIN(number) ASC",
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

/// Lists all groups (both visible and hidden) with channel counts and hidden flag.
pub fn list_all_groups_with_visibility() -> Vec<(String, usize, bool)> {
    let conn = db().lock();
    let Ok(mut stmt) = conn.prepare(
        "SELECT c.group_name, COUNT(*),
                CASE WHEN hg.group_name IS NOT NULL THEN 1 ELSE 0 END AS is_hidden
         FROM channels c
         LEFT JOIN hidden_groups hg ON hg.group_name = c.group_name
         GROUP BY c.group_name
         ORDER BY MIN(c.number) ASC",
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

/// Shows or hides an entire channel group (`hidden_groups`).
pub fn set_group_hidden(group_name: &str, hidden: bool) -> Result<()> {
    let conn = db().lock();
    set_group_hidden_in(&conn, group_name, hidden)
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
    let conn = db().lock();
    set_channel_override_in(&conn, channel_key, custom_name, custom_number)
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
    Ok(())
}

/// Stores the latest health probe status for a channel.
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
    Ok(())
}

/// Stores the latest health probe status for an individual failover stream source.
pub fn set_stream_health(
    stream_key: &str,
    status: HealthStatus,
    latency_ms: u32,
) -> Result<()> {
    let conn = db().lock();
    set_stream_health_in(&conn, stream_key, status, latency_ms)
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
    let conn = db().lock();
    conn.execute(
        "UPDATE channel_state SET health_status = NULL, health_checked_at = 0, health_latency_ms = 0",
        [],
    )?;
    conn.execute("DELETE FROM stream_health", [])?;
    Ok(())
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
    let mut conn = db().lock();
    move_favorite_item_in(&mut conn, list_id, channel_key, delta)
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
            "SELECT channel_key FROM favorite_list_items WHERE list_id = ?1 ORDER BY position ASC, channel_key ASC",
        )?;
        st.query_map([lid], |r| r.get(0))?
            .filter_map(Result::ok)
            .collect()
    } else {
        let mut st = tx.prepare(
            "SELECT channel_key FROM channel_state WHERE favorite = 1 ORDER BY favorite_order ASC, channel_key ASC",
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
    let conn = db().lock();
    toggle_favorite_in(&conn, channel_key)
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
    let conn = db().lock();
    record_last_play_in(&conn, channel_key, stream_key)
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

        let playable = playable_channel_streams_in(&conn, vtv1.id, true);
        assert_eq!(playable.len(), 1);
        assert_eq!(playable[0].stream_key, streams[1].stream_key);
        assert_eq!(playable[0].health_status, Some(HealthStatus::Ok));
    }
}

