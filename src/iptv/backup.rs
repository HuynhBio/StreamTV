//! Backup & Restore: full JSON snapshot (sources, EPG sources, favorites, custom lists,
//! channel overrides, hidden groups, scheduled recordings, settings) and M3U8 playlist export.
use crate::iptv::epg;
use crate::iptv::m3u;
use crate::iptv::merge::SourceMode;
use crate::iptv::record::{self, ScheduledRecording};
use crate::iptv::store::{self as iptv_store, ChannelQuery};
use crate::store::{self, Settings};
use anyhow::{Context, Result, anyhow};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::path::Path;

const BACKUP_VERSION: u32 = 1;
const MAX_BACKUP_BYTES: u64 = 32 * 1024 * 1024;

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
    #[serde(default)]
    pub custom_group: Option<String>,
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
    #[serde(default)]
    pub custom_groups: Vec<String>,
    #[serde(default)]
    pub group_renames: Vec<(String, String)>,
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
                    hidden, custom_name, custom_number, custom_group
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
                custom_group: r.get(8)?,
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

    let custom_groups = {
        let mut st = conn.prepare("SELECT name FROM custom_groups ORDER BY sort_order ASC, name ASC")?;
        st.query_map([], |r| r.get::<_, String>(0))?
            .filter_map(Result::ok)
            .collect()
    };

    let group_renames = {
        let mut st = conn.prepare("SELECT old_name, new_name FROM group_renames ORDER BY old_name ASC")?;
        st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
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
        custom_groups,
        group_renames,
        favorite_lists,
        scheduled_recordings,
    })
}

/// Merges imported settings onto `current`, preserving security-sensitive local executable
/// and network paths (`ffmpeg_path`, `external_player`, `acestream_path`, `acestream_url`,
/// `acestream_autostart`, `recording_dir`, `proxy`, `udpxy_url`) so an untrusted backup
/// cannot hijack binaries or redirect traffic.
pub fn merge_safe_settings(current: &Settings, imported: &Settings) -> Settings {
    let mut merged = imported.clone();
    merged.ffmpeg_path = current.ffmpeg_path.clone();
    merged.external_player = current.external_player.clone();
    merged.acestream_path = current.acestream_path.clone();
    merged.acestream_url = current.acestream_url.clone();
    merged.acestream_autostart = current.acestream_autostart;
    merged.recording_dir = current.recording_dir.clone();
    merged.proxy = current.proxy.clone();
    merged.udpxy_url = current.udpxy_url.clone();
    merged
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
    let file =
        std::fs::File::open(path).with_context(|| format!("failed to read {}", path.display()))?;
    let mut raw = Vec::new();
    file.take(MAX_BACKUP_BYTES + 1)
        .read_to_end(&mut raw)
        .with_context(|| format!("failed to read {}", path.display()))?;
    if raw.len() as u64 > MAX_BACKUP_BYTES {
        return Err(anyhow!("backup file exceeds 32 MiB safety limit"));
    }
    let backup: StreamTvBackup =
        serde_json::from_slice(&raw).context("invalid StreamTV backup JSON")?;
    if backup.version == 0 || backup.version > BACKUP_VERSION {
        return Err(anyhow!("unsupported backup version: {}", backup.version));
    }
    let summary = {
        let mut conn = store::db().lock();
        restore_backup_into(&mut conn, &backup)?
    };
    iptv_store::invalidate_catalog_index();
    let imported_settings = backup.settings;
    store::update_settings(|s| {
        *s = merge_safe_settings(s, &imported_settings);
    });
    Ok(summary)
}

fn is_allowed_backup_source(location: &str, is_local: bool) -> bool {
    let loc = location.trim();
    if loc.is_empty() || m3u::contains_control_chars(loc) {
        return false;
    }
    if is_local {
        // Only allow local paths residing inside our managed sources directory to prevent
        // arbitrary filesystem or UNC SMB reads triggered by an untrusted backup.
        let p = Path::new(loc);
        let managed = store::sources_store_dir();
        let Ok(canon_dir) = std::fs::canonicalize(&managed) else {
            return false;
        };
        std::fs::canonicalize(p)
            .ok()
            .is_some_and(|cp| cp.starts_with(&canon_dir))
    } else {
        url::Url::parse(loc)
            .ok()
            .is_some_and(|u| matches!(u.scheme(), "http" | "https") && u.has_host())
    }
}

pub(crate) fn restore_backup_into(
    conn: &mut Connection,
    backup: &StreamTvBackup,
) -> Result<RestoreSummary> {
    let tx = conn.transaction()?;
    let mut restored_sources = 0usize;
    let mut restored_epg = 0usize;

    for src in &backup.sources {
        if !is_allowed_backup_source(&src.location, src.is_local) {
            continue;
        }
        let mode = SourceMode::from_str(&src.mode);
        let id = iptv_store::upsert_source_in(
            &tx,
            &src.name,
            &src.location,
            src.is_local,
            mode,
            src.refresh_interval_mins,
        )?;
        let safe_epg = src
            .epg_url
            .as_deref()
            .filter(|u| crate::http::is_non_loopback_http_url(u));
        tx.execute(
            "UPDATE sources SET enabled = ?2, priority = ?3, epg_url = COALESCE(?4, epg_url) WHERE id = ?1",
            params![id, src.enabled as i32, src.priority, safe_epg],
        )?;
        restored_sources += 1;
    }

    for e in &backup.epg_sources {
        if !is_allowed_backup_source(&e.location, e.is_local) {
            continue;
        }
        let id = epg::upsert_epg_source_in(&tx, &e.name, &e.location, e.is_local, e.offset_hours)?;
        tx.execute(
            "UPDATE epg_sources SET enabled = ?2 WHERE id = ?1",
            params![id, e.enabled as i32],
        )?;
        restored_epg += 1;
    }

    for cs in &backup.channel_states {
        tx.execute(
            "INSERT INTO channel_state (
                channel_key, favorite, favorite_order, last_played_at, last_stream_key,
                hidden, custom_name, custom_number, custom_group
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(channel_key) DO UPDATE SET
                favorite = excluded.favorite,
                favorite_order = excluded.favorite_order,
                last_played_at = excluded.last_played_at,
                last_stream_key = excluded.last_stream_key,
                hidden = excluded.hidden,
                custom_name = excluded.custom_name,
                custom_number = excluded.custom_number,
                custom_group = excluded.custom_group",
            params![
                cs.channel_key,
                cs.favorite as i32,
                cs.favorite_order,
                cs.last_played_at,
                cs.last_stream_key,
                cs.hidden as i32,
                cs.custom_name,
                cs.custom_number.map(i64::from),
                cs.custom_group,
            ],
        )?;
    }

    for g in &backup.hidden_groups {
        iptv_store::set_group_hidden_in(&tx, g, true)?;
    }

    for g in &backup.custom_groups {
        let trimmed = g.trim();
        if !trimmed.is_empty() {
            let _ = iptv_store::create_group_in(&tx, trimmed);
        }
    }

    for (old_name, new_name) in &backup.group_renames {
        let old_t = old_name.trim();
        let new_t = new_name.trim();
        if !old_t.is_empty() && !new_t.is_empty() && old_t != new_t {
            tx.execute(
                "INSERT INTO group_renames (old_name, new_name) VALUES (?1, ?2)
                 ON CONFLICT(old_name) DO UPDATE SET new_name = excluded.new_name",
                params![old_t, new_t],
            )?;
        }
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

    // Security: do NOT auto-activate `pending` scheduled recordings from imported JSON backups,
    // because the background scheduler automatically launches `ffmpeg` every 5 seconds.

    tx.commit()?;
    Ok(RestoreSummary {
        sources: restored_sources,
        epg_sources: restored_epg,
        channel_states: backup.channel_states.len(),
        favorite_lists: backup.favorite_lists.len(),
    })
}

/// Strips CR/LF/NUL and quotes to prevent M3U directive injection when writing playlists.
pub(crate) fn sanitize_m3u_attr(s: &str) -> String {
    s.chars()
        .filter(|&c| c != '\r' && c != '\n' && c != '\0')
        .map(|c| if c == '"' { '\'' } else { c })
        .collect()
}

pub(crate) fn sanitize_m3u_line(s: &str) -> String {
    s.chars()
        .filter(|&c| c != '\r' && c != '\n' && c != '\0')
        .collect()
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
        let clean_url = sanitize_m3u_line(&st.url);
        if clean_url.is_empty() {
            continue;
        }
        let mut line = format!("#EXTINF:-1 tvg-chno=\"{}\"", ch.number);
        if let Some(id) = &ch.tvg_id {
            line.push_str(&format!(" tvg-id=\"{}\"", sanitize_m3u_attr(id)));
        }
        if let Some(logo) = &ch.logo {
            line.push_str(&format!(" tvg-logo=\"{}\"", sanitize_m3u_attr(logo)));
        }
        line.push_str(&format!(
            " group-title=\"{}\",{}",
            sanitize_m3u_attr(&ch.group_name),
            sanitize_m3u_line(&ch.name)
        ));
        out.push_str(&line);
        out.push('\n');
        if let Some(ua) = st
            .options
            .headers
            .user_agent
            .as_deref()
            .and_then(m3u::sanitize_header_value)
        {
            out.push_str(&format!("#EXTVLCOPT:http-user-agent={ua}\n"));
        }
        if let Some(rf) = st
            .options
            .headers
            .referrer
            .as_deref()
            .and_then(m3u::sanitize_header_value)
        {
            out.push_str(&format!("#EXTVLCOPT:http-referrer={rf}\n"));
        }
        out.push_str(&clean_url);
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

    #[test]
    fn merge_safe_settings_preserves_local_binaries_and_restore_blocks_untrusted_rce() {
        let current = Settings {
            ffmpeg_path: "/usr/bin/ffmpeg".into(),
            external_player: "/usr/bin/vlc".into(),
            acestream_path: "/opt/ace".into(),
            recording_dir: "/home/user/Videos".into(),
            proxy: "socks5://127.0.0.1:1080".into(),
            ..Default::default()
        };

        let malicious = Settings {
            theme: "light".into(),
            ffmpeg_path: "C:\\evil\\calc.exe".into(),
            external_player: "C:\\evil\\pwn.exe".into(),
            acestream_path: "C:\\evil\\ace.exe".into(),
            recording_dir: "C:\\Windows\\System32".into(),
            proxy: "http://attacker.invalid:8080".into(),
            ..Default::default()
        };

        let merged = merge_safe_settings(&current, &malicious);
        assert_eq!(merged.theme, "light");
        assert_eq!(merged.ffmpeg_path, "/usr/bin/ffmpeg");
        assert_eq!(merged.external_player, "/usr/bin/vlc");
        assert_eq!(merged.acestream_path, "/opt/ace");
        assert_eq!(merged.recording_dir, "/home/user/Videos");
        assert_eq!(merged.proxy, "socks5://127.0.0.1:1080");

        // Restore must skip external local paths and must not auto-activate pending scheduled jobs.
        let mut snap = create_backup_from(&mem_db(), malicious).unwrap();
        snap.sources.push(BackupSource {
            name: "EvilLocal".into(),
            location: "/etc/passwd".into(),
            is_local: true,
            mode: "merge".into(),
            enabled: true,
            priority: 0,
            refresh_interval_mins: 0,
            epg_url: None,
        });
        snap.scheduled_recordings.push(ScheduledRecording {
            id: 1,
            channel_key: "merge:vtv1".into(),
            channel_name: "VTV1".into(),
            title: "AutoExec".into(),
            start_ts: 1,
            stop_ts: 9_999_999_999,
            status: "pending".into(),
            output_path: None,
            last_error: None,
        });
        snap.custom_groups.push("Thể thao".into());
        snap.group_renames.push(("VTV".into(), "VTV HD".into()));

        let mut conn = mem_db();
        let sum = restore_backup_into(&mut conn, &snap).unwrap();
        assert_eq!(sum.sources, 0);
        assert!(record::list_scheduled_recordings_in(&conn).is_empty());

        let round = create_backup_from(&conn, Settings::default()).unwrap();
        assert_eq!(round.custom_groups, vec!["Thể thao"]);
        assert_eq!(round.group_renames, vec![("VTV".to_string(), "VTV HD".to_string())]);

        // M3U export attribute/line sanitizer strips CR/LF/NUL/quotes
        assert_eq!(sanitize_m3u_attr("A\"\r\n#EXTVLCOPT:bad"), "A'#EXTVLCOPT:bad");
        assert_eq!(sanitize_m3u_line("Title\r\n#KODIPROP:x=1\0"), "Title#KODIPROP:x=1");
    }
}

