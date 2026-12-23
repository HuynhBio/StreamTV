//! Backup & Restore: full JSON snapshot (sources, EPG sources, favorites, custom lists,
//! channel overrides, hidden groups, scheduled recordings, settings) and M3U8 playlist export.
use crate::iptv::epg;
use crate::iptv::merge::SourceMode;
use crate::iptv::record::{self, ScheduledRecording};
use crate::iptv::store::{self as iptv_store, ChannelQuery};
use crate::store::{self, Settings};
use anyhow::{Context, Result};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use std::path::Path;

const BACKUP_VERSION: u32 = 1;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BackupSource {
    pub name: String,
    pub location: String,
    pub is_local: bool,
    pub mode: String,
    pub enabled: bool,
    pub priority: i32,
    pub refresh_interval_mins: u32,
    pub epg_url: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BackupEpgSource {
    pub name: String,
    pub location: String,
    pub is_local: bool,
    pub enabled: bool,
    pub offset_hours: i32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BackupChannelState {
    pub channel_key: String,
    pub favorite: bool,
    pub favorite_order: i64,
    pub last_played_at: i64,
    pub last_stream_key: Option<String>,
    pub hidden: bool,
    pub custom_name: Option<String>,
    pub custom_number: Option<u32>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BackupFavoriteList {
    pub name: String,
    pub channel_keys: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StreamTvBackup {
    pub version: u32,
    pub exported_at: i64,
    pub settings: Settings,
    pub sources: Vec<BackupSource>,
    pub epg_sources: Vec<BackupEpgSource>,
    pub channel_states: Vec<BackupChannelState>,
    pub hidden_groups: Vec<String>,
    pub favorite_lists: Vec<BackupFavoriteList>,
    #[serde(default)]
    pub scheduled_recordings: Vec<ScheduledRecording>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct RestoreSummary {
    pub sources: usize,
    pub epg_sources: usize,
    pub channel_states: usize,
    pub favorite_lists: usize,
}

/// Builds a complete JSON backup snapshot from the active database and settings.
pub fn create_backup() -> Result<StreamTvBackup> {
    let settings = (*store::settings_snapshot()).clone();
    let conn = store::db().lock();
    create_backup_from(&conn, settings)
}

pub(crate) fn create_backup_from(conn: &Connection, settings: Settings) -> Result<StreamTvBackup> {
    let sources = iptv_store::list_sources_in(conn)
        .into_iter()
        .map(|s| BackupSource {
            name: s.name,
            location: s.location,
            is_local: s.is_local,
            mode: s.mode.as_str().into(),
            enabled: s.enabled,
            priority: s.priority,
            refresh_interval_mins: s.refresh_interval_mins,
            epg_url: s.epg_url,
        })
        .collect();

    let epg_sources = epg::list_epg_sources_in(conn)
        .into_iter()
        .map(|e| BackupEpgSource {
            name: e.name,
            location: e.location,
            is_local: e.is_local,
            enabled: e.enabled,
            offset_hours: e.offset_hours,
        })
        .collect();

    let channel_states = {
        let mut st = conn.prepare(
            "SELECT channel_key, favorite, favorite_order, last_played_at, last_stream_key,
                    hidden, custom_name, custom_number
             FROM channel_state",
        )?;
        st.query_map([], |r| {
            Ok(BackupChannelState {
                channel_key: r.get(0)?,
                favorite: r.get::<_, i32>(1)? != 0,
                favorite_order: r.get(2)?,
                last_played_at: r.get(3)?,
                last_stream_key: r.get(4)?,
                hidden: r.get::<_, i32>(5)? != 0,
                custom_name: r.get(6)?,
                custom_number: r.get::<_, Option<i64>>(7)?.filter(|&n| n > 0).map(|n| n as u32),
            })
        })?
        .filter_map(Result::ok)
        .collect()
    };

    let hidden_groups = {
        let mut st = conn.prepare("SELECT group_name FROM hidden_groups ORDER BY group_name ASC")?;
        st.query_map([], |r| r.get::<_, String>(0))?
            .filter_map(Result::ok)
            .collect()
    };

    let favorite_lists = iptv_store::list_favorite_lists_in(conn)
        .into_iter()
        .map(|fl| {
            let keys: Vec<String> = conn
                .prepare(
                    "SELECT channel_key FROM favorite_list_items WHERE list_id = ?1 ORDER BY position ASC",
                )
                .and_then(|mut st| {
                    let rows = st.query_map([fl.id], |r| r.get::<_, String>(0))?;
                    Ok(rows.filter_map(Result::ok).collect())
                })
                .unwrap_or_default();
            BackupFavoriteList {
                name: fl.name,
                channel_keys: keys,
            }
        })
        .collect();

    let scheduled_recordings = record::list_scheduled_recordings_in(conn);

    Ok(StreamTvBackup {
        version: BACKUP_VERSION,
        exported_at: chrono::Utc::now().timestamp(),
        settings,
        sources,
        epg_sources,
        channel_states,
        hidden_groups,
        favorite_lists,
        scheduled_recordings,
    })
}

/// Exports the full JSON backup to `path`.
pub fn export_json_file(path: &Path) -> Result<()> {
    let backup = create_backup()?;
    let json = serde_json::to_string_pretty(&backup)?;
    std::fs::write(path, json).with_context(|| format!("failed to write {}", path.display()))?;
    Ok(())
}

/// Restores a JSON backup file into SQLite and `Settings`.
pub fn import_json_file(path: &Path) -> Result<RestoreSummary> {
    let raw = std::fs::read_to_string(path)
        .with_context(|| format!("failed to read {}", path.display()))?;
    let backup: StreamTvBackup =
        serde_json::from_str(&raw).context("invalid StreamTV backup JSON")?;
    let summary = {
        let mut conn = store::db().lock();
        restore_backup_into(&mut conn, &backup)?
    };
    let restored_settings = backup.settings;
    store::update_settings(|s| *s = restored_settings);
    Ok(summary)
}

pub(crate) fn restore_backup_into(
    conn: &mut Connection,
    backup: &StreamTvBackup,
) -> Result<RestoreSummary> {
    let tx = conn.transaction()?;

    for src in &backup.sources {
        let mode = SourceMode::from_str(&src.mode);
        let id = iptv_store::upsert_source_in(
            &tx,
            &src.name,
            &src.location,
            src.is_local,
            mode,
            src.refresh_interval_mins,
        )?;
        tx.execute(
            "UPDATE sources SET enabled = ?2, priority = ?3, epg_url = COALESCE(?4, epg_url) WHERE id = ?1",
            params![id, src.enabled as i32, src.priority, src.epg_url],
        )?;
    }

    for e in &backup.epg_sources {
        let id = epg::upsert_epg_source_in(&tx, &e.name, &e.location, e.is_local, e.offset_hours)?;
        tx.execute(
            "UPDATE epg_sources SET enabled = ?2 WHERE id = ?1",
            params![id, e.enabled as i32],
        )?;
    }

    for cs in &backup.channel_states {
        tx.execute(
            "INSERT INTO channel_state (
                channel_key, favorite, favorite_order, last_played_at, last_stream_key,
                hidden, custom_name, custom_number
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(channel_key) DO UPDATE SET
                favorite = excluded.favorite,
                favorite_order = excluded.favorite_order,
                last_played_at = excluded.last_played_at,
                last_stream_key = excluded.last_stream_key,
                hidden = excluded.hidden,
                custom_name = excluded.custom_name,
                custom_number = excluded.custom_number",
            params![
                cs.channel_key,
                cs.favorite as i32,
                cs.favorite_order,
                cs.last_played_at,
                cs.last_stream_key,
                cs.hidden as i32,
                cs.custom_name,
                cs.custom_number.map(i64::from),
            ],
        )?;
    }

    for g in &backup.hidden_groups {
        iptv_store::set_group_hidden_in(&tx, g, true)?;
    }

    for fl in &backup.favorite_lists {
        let lid = iptv_store::create_favorite_list_in(&tx, &fl.name)?;
        tx.execute("DELETE FROM favorite_list_items WHERE list_id = ?1", [lid])?;
        for (pos, key) in fl.channel_keys.iter().enumerate() {
            tx.execute(
                "INSERT OR IGNORE INTO favorite_list_items (list_id, channel_key, position) VALUES (?1, ?2, ?3)",
                params![lid, key, pos as i64],
            )?;
        }
    }

    for sr in &backup.scheduled_recordings {
        if sr.stop_ts > sr.start_ts && sr.status == "pending" {
            let _ = record::add_scheduled_recording_in(
                &tx,
                &sr.channel_key,
                &sr.channel_name,
                &sr.title,
                sr.start_ts,
                sr.stop_ts,
            );
        }
    }

    tx.commit()?;
    Ok(RestoreSummary {
        sources: backup.sources.len(),
        epg_sources: backup.epg_sources.len(),
        channel_states: backup.channel_states.len(),
        favorite_lists: backup.favorite_lists.len(),
    })
}

/// Exports visible channels (or favorites only) into a clean standard `.m3u8` file.
pub fn export_m3u8_file(path: &Path, favorites_only: bool) -> Result<usize> {
    let channels = iptv_store::query_channels(&ChannelQuery {
        favorites_only,
        include_hidden_groups: false,
        ..Default::default()
    });
    let mut out = String::from("#EXTM3U\n");
    let mut written = 0usize;
    for ch in channels {
        let streams = iptv_store::playable_channel_streams(ch.id);
        let idx = iptv_store::preferred_stream_index(&streams, ch.last_stream_key.as_deref());
        let Some(st) = streams.get(idx) else {
            continue;
        };
        let esc = |s: &str| s.replace('"', "'");
        let mut line = format!("#EXTINF:-1 tvg-chno=\"{}\"", ch.number);
        if let Some(id) = &ch.tvg_id {
            line.push_str(&format!(" tvg-id=\"{}\"", esc(id)));
        }
        if let Some(logo) = &ch.logo {
            line.push_str(&format!(" tvg-logo=\"{}\"", esc(logo)));
        }
        line.push_str(&format!(" group-title=\"{}\",{}", esc(&ch.group_name), ch.name));
        out.push_str(&line);
        out.push('\n');
        if let Some(ua) = &st.options.headers.user_agent {
            out.push_str(&format!("#EXTVLCOPT:http-user-agent={ua}\n"));
        }
        if let Some(rf) = &st.options.headers.referrer {
            out.push_str(&format!("#EXTVLCOPT:http-referrer={rf}\n"));
        }
        out.push_str(&st.url);
        out.push('\n');
        written += 1;
    }
    std::fs::write(path, out).with_context(|| format!("failed to write {}", path.display()))?;
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mem_db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(&format!(
            "{}\n{}\n{}",
            iptv_store::IPTV_TABLES,
            epg::EPG_TABLES,
            record::RECORDING_TABLES
        ))
        .unwrap();
        conn
    }

    #[test]
    fn round_trips_full_backup_and_restore_in_sqlite() {
        let conn1 = mem_db();
        iptv_store::upsert_source_in(&conn1, "MyTV", "https://ex/list.m3u", false, SourceMode::Merge, 60)
            .unwrap();
        epg::upsert_epg_source_in(&conn1, "VNEPG", "https://ex/epg.xml", false, 1).unwrap();
        iptv_store::toggle_favorite_in(&conn1, "merge:vtv1").unwrap();
        iptv_store::set_channel_override_in(&conn1, "merge:vtv1", Some("VTV1 Custom"), Some(7))
            .unwrap();
        iptv_store::set_group_hidden_in(&conn1, "Spam", true).unwrap();
        let lid = iptv_store::create_favorite_list_in(&conn1, "Sports").unwrap();
        iptv_store::toggle_channel_in_list_in(&conn1, lid, "merge:vtv1").unwrap();

        let snap = create_backup_from(&conn1, Settings::default()).unwrap();
        let json = serde_json::to_string(&snap).unwrap();
        let decoded: StreamTvBackup = serde_json::from_str(&json).unwrap();

        let mut conn2 = mem_db();
        let sum = restore_backup_into(&mut conn2, &decoded).unwrap();
        assert_eq!(sum.sources, 1);
        assert_eq!(sum.epg_sources, 1);
        assert_eq!(sum.channel_states, 1);
        assert_eq!(sum.favorite_lists, 1);

        assert_eq!(iptv_store::list_sources_in(&conn2)[0].name, "MyTV");
        assert_eq!(epg::list_epg_sources_in(&conn2)[0].offset_hours, 1);
        assert_eq!(iptv_store::list_favorite_lists_in(&conn2)[0].name, "Sports");
    }
}

