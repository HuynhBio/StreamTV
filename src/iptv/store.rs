//! SQLite persistence for IPTV sources, aggregated channels, failover streams, and user state (`LastPlay`, favorites, history).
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
    hidden INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS hidden_groups (
    group_name TEXT PRIMARY KEY
);";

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
    pub video_title: Option<String>,
    pub video_desc: Option<String>,
    pub is_drm: bool,
    pub drm_scheme: Option<DrmScheme>,
    pub is_acestream: bool,
    pub stream_count: usize,
    pub favorite: bool,
    pub last_played_at: i64,
    pub last_stream_key: Option<String>,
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
}

#[derive(Clone, Debug, Default)]
pub struct ChannelQuery<'a> {
    pub search: &'a str,
    pub group: Option<&'a str>,
    pub favorites_only: bool,
    pub recent_only: bool,
    pub include_hidden_groups: bool,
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
                epg_url, updated_at, channel_count, last_error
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
            updated_at: r.get(9)?,
            channel_count: r.get::<_, i64>(10)?.max(0) as usize,
            last_error: r.get(11)?,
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

pub fn set_source_error(source_id: i64, err: &str) -> Result<()> {
    let conn = db().lock();
    conn.execute(
        "UPDATE sources SET last_error = ?2 WHERE id = ?1",
        params![source_id, err],
    )?;
    Ok(())
}

#[allow(dead_code)]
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

#[allow(dead_code)]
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

pub fn delete_source(source_id: i64) -> Result<usize> {
    let mut conn = db().lock();
    delete_source_in(&mut conn, source_id)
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

    let mut sql = String::from(
        "SELECT c.id, c.channel_key, c.number, c.name, c.group_name, c.logo, c.tvg_id,
                c.video_title, c.video_desc, c.is_drm, c.drm_scheme, c.is_acestream,
                (SELECT COUNT(*) FROM channel_streams s WHERE s.channel_id = c.id) AS stream_count,
                COALESCE(st.favorite, 0) AS favorite,
                COALESCE(st.last_played_at, 0) AS last_played_at,
                st.last_stream_key
         FROM channels c
         LEFT JOIN channel_state st ON st.channel_key = c.channel_key
         WHERE COALESCE(st.hidden, 0) = 0",
    );

    let mut params_vec: Vec<rusqlite::types::Value> = Vec::new();

    if !q.include_hidden_groups {
        sql.push_str(" AND c.group_name NOT IN (SELECT group_name FROM hidden_groups)");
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
            sql.push_str(&format!(" AND (c.search_name LIKE ?{p_like} OR c.number = ?{p_num})"));
        } else {
            sql.push_str(&format!(" AND c.search_name LIKE ?{p_like}"));
        }
    }

    if q.favorites_only {
        sql.push_str(" ORDER BY COALESCE(st.favorite_order, 0) ASC, c.number ASC");
    } else if q.recent_only {
        sql.push_str(" ORDER BY COALESCE(st.last_played_at, 0) DESC, c.number ASC");
    } else {
        sql.push_str(" ORDER BY c.number ASC, c.id ASC");
    }

    let Ok(mut stmt) = conn.prepare(&sql) else {
        return Vec::new();
    };
    stmt.query_map(rusqlite::params_from_iter(params_vec), |r| {
        Ok(ChannelRecord {
            id: r.get(0)?,
            channel_key: r.get(1)?,
            number: r.get::<_, i64>(2)?.max(0) as u32,
            name: r.get(3)?,
            group_name: r.get(4)?,
            logo: r.get(5)?,
            tvg_id: r.get(6)?,
            video_title: r.get(7)?,
            video_desc: r.get(8)?,
            is_drm: r.get::<_, i32>(9)? != 0,
            drm_scheme: r.get::<_, Option<String>>(10)?.as_deref().and_then(DrmScheme::from_str),
            is_acestream: r.get::<_, i32>(11)? != 0,
            stream_count: r.get::<_, i64>(12)?.max(0) as usize,
            favorite: r.get::<_, i32>(13)? != 0,
            last_played_at: r.get(14)?,
            last_stream_key: r.get(15)?,
        })
    })
    .map(|rows| rows.filter_map(Result::ok).collect())
    .unwrap_or_default()
}

/// Returns all ordered failover streams for `channel_id`.
pub fn channel_streams(channel_id: i64) -> Vec<ChannelStreamRecord> {
    let conn = db().lock();
    channel_streams_in(&conn, channel_id)
}

pub(crate) fn channel_streams_in(conn: &Connection, channel_id: i64) -> Vec<ChannelStreamRecord> {
    let Ok(mut stmt) = conn.prepare(
        "SELECT id, channel_id, source_id, source_name, stream_key, url, kind, drm_scheme,
                user_agent, referrer, origin, cookie, extra_headers, decryption_key, network_caching
         FROM channel_streams
         WHERE channel_id = ?1
         ORDER BY sort_order ASC, id ASC",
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
        })
    })
    .map(|rows| rows.filter_map(Result::ok).collect())
    .unwrap_or_default()
}

/// Lists all visible channel groups and their channel counts.
#[allow(dead_code)]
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

/// Toggles a channel's favorite flag and returns the new favorite state.
#[allow(dead_code)]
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
}

