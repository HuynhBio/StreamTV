//! Phase 5: Instant recording filename formatting, SQLite Recording Scheduler, and background FFmpeg recorder.
use crate::external::{ffmpeg_path, hide_window};
use crate::iptv::m3u::resolve_multicast_url;
use crate::iptv::store::{self as iptv_store, ChannelStreamRecord};
use crate::store;
use anyhow::{Context, Result, bail};
use chrono::{Local, Utc};
use parking_lot::Mutex;
use rusqlite::{Connection, params};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::OnceLock;

/// SQLite DDL for scheduled recordings.
pub const RECORDING_TABLES: &str = "\
CREATE TABLE IF NOT EXISTS scheduled_recordings (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    channel_key TEXT NOT NULL,
    channel_name TEXT NOT NULL,
    title TEXT NOT NULL,
    start_ts INTEGER NOT NULL,
    stop_ts INTEGER NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending',
    output_path TEXT,
    last_error TEXT
);
CREATE INDEX IF NOT EXISTS idx_sched_rec_status ON scheduled_recordings(status, start_ts);";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScheduleStatus {
    Pending,
    Recording,
    Done,
    Failed,
    Cancelled,
}

impl ScheduleStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Recording => "recording",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn from_str(s: &str) -> Self {
        match s {
            "recording" => Self::Recording,
            "done" => Self::Done,
            "failed" => Self::Failed,
            "cancelled" => Self::Cancelled,
            _ => Self::Pending,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ScheduledRecording {
    pub id: i64,
    pub channel_key: String,
    pub channel_name: String,
    pub title: String,
    pub start_ts: i64,
    pub stop_ts: i64,
    pub status: String,
    pub output_path: Option<String>,
    pub last_error: Option<String>,
}

impl ScheduledRecording {
    pub fn status_enum(&self) -> ScheduleStatus {
        ScheduleStatus::from_str(&self.status)
    }
}

/// Resolves the active recordings output directory (respecting custom setting and Portable mode).
pub fn recordings_dir() -> PathBuf {
    let custom = store::settings_snapshot().recording_dir.trim().to_string();
    let dir = if !custom.is_empty() {
        PathBuf::from(custom)
    } else if let Some(root) = store::portable_root_dir() {
        root.join("recordings")
    } else {
        dirs::video_dir()
            .unwrap_or_else(store::data_dir)
            .join("StreamTV")
    };
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// Sanitizes a channel or programme name into a safe cross-platform filename component.
pub fn sanitize_filename(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        let bad = matches!(
            ch,
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '\0'..='\x1f'
        );
        if bad {
            out.push('_');
        } else {
            out.push(ch);
        }
    }
    let trimmed = out.trim().trim_matches('.');
    if trimmed.is_empty() {
        "recording".into()
    } else {
        trimmed.chars().take(80).collect()
    }
}

/// Builds a recording output path using the configured template (`{channel}_{date}_{time}`).
pub fn build_recording_path(
    dir: &Path,
    template: &str,
    channel: &str,
    title: Option<&str>,
    ext: &str,
) -> PathBuf {
    let now = Local::now();
    let date = now.format("%Y%m%d").to_string();
    let time = now.format("%H%M%S").to_string();
    let safe_ch = sanitize_filename(channel);
    let safe_title = title
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(sanitize_filename)
        .unwrap_or_else(|| safe_ch.clone());

    let tpl = if template.trim().is_empty() {
        "{channel}_{date}_{time}"
    } else {
        template.trim()
    };
    let stem = tpl
        .replace("{channel}", &safe_ch)
        .replace("{title}", &safe_title)
        .replace("{date}", &date)
        .replace("{time}", &time);
    let clean_stem = sanitize_filename(&stem);
    let clean_ext = match ext.trim().trim_start_matches('.').to_ascii_lowercase().as_str() {
        "mp4" => "mp4",
        "mkv" => "mkv",
        _ => "ts",
    };
    dir.join(format!("{clean_stem}.{clean_ext}"))
}

// ───────────────────────── SQLite CRUD for schedules ─────────────────────────

pub fn add_scheduled_recording(
    channel_key: &str,
    channel_name: &str,
    title: &str,
    start_ts: i64,
    stop_ts: i64,
) -> Result<i64> {
    let conn = store::db().lock();
    add_scheduled_recording_in(&conn, channel_key, channel_name, title, start_ts, stop_ts)
}

pub(crate) fn add_scheduled_recording_in(
    conn: &Connection,
    channel_key: &str,
    channel_name: &str,
    title: &str,
    start_ts: i64,
    stop_ts: i64,
) -> Result<i64> {
    if stop_ts <= start_ts {
        bail!("end time must be after start time");
    }
    conn.execute(
        "INSERT INTO scheduled_recordings (channel_key, channel_name, title, start_ts, stop_ts, status)
         VALUES (?1, ?2, ?3, ?4, ?5, 'pending')",
        params![channel_key, channel_name, title, start_ts, stop_ts],
    )?;
    Ok(conn.last_insert_rowid())
}

pub fn list_scheduled_recordings() -> Vec<ScheduledRecording> {
    let conn = store::db().lock();
    list_scheduled_recordings_in(&conn)
}

pub(crate) fn list_scheduled_recordings_in(conn: &Connection) -> Vec<ScheduledRecording> {
    let Ok(mut st) = conn.prepare(
        "SELECT id, channel_key, channel_name, title, start_ts, stop_ts, status, output_path, last_error
         FROM scheduled_recordings
         ORDER BY start_ts ASC, id ASC",
    ) else {
        return Vec::new();
    };
    st.query_map([], |r| {
        Ok(ScheduledRecording {
            id: r.get(0)?,
            channel_key: r.get(1)?,
            channel_name: r.get(2)?,
            title: r.get(3)?,
            start_ts: r.get(4)?,
            stop_ts: r.get(5)?,
            status: r.get(6)?,
            output_path: r.get(7)?,
            last_error: r.get(8)?,
        })
    })
    .map(|rows| rows.filter_map(Result::ok).collect())
    .unwrap_or_default()
}

pub fn delete_scheduled_recording(id: i64) -> Result<()> {
    stop_background_job(id);
    let conn = store::db().lock();
    conn.execute("DELETE FROM scheduled_recordings WHERE id = ?1", [id])?;
    Ok(())
}

fn update_schedule_state(
    id: i64,
    status: ScheduleStatus,
    output_path: Option<&str>,
    last_error: Option<&str>,
) {
    let conn = store::db().lock();
    let _ = conn.execute(
        "UPDATE scheduled_recordings
         SET status = ?2,
             output_path = COALESCE(?3, output_path),
             last_error = ?4
         WHERE id = ?1",
        params![id, status.as_str(), output_path, last_error],
    );
}

// ───────────────────────── Background FFmpeg scheduler ─────────────────────────

struct ActiveJob {
    child: Child,
    stop_ts: i64,
    output_path: String,
}

fn jobs() -> &'static Mutex<HashMap<i64, ActiveJob>> {
    static JOBS: OnceLock<Mutex<HashMap<i64, ActiveJob>>> = OnceLock::new();
    JOBS.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn stop_background_job(id: i64) {
    if let Some(mut job) = jobs().lock().remove(&id) {
        let _ = job.child.kill();
        let _ = job.child.wait();
        update_schedule_state(id, ScheduleStatus::Cancelled, Some(&job.output_path), None);
    }
}

/// Gracefully terminates all background scheduled FFmpeg recordings on app quit.
pub fn shutdown_all_jobs() {
    let mut map = jobs().lock();
    for (id, mut job) in map.drain() {
        let _ = job.child.kill();
        let _ = job.child.wait();
        update_schedule_state(id, ScheduleStatus::Done, Some(&job.output_path), None);
    }
}

/// Returns how many background scheduled recordings are currently active.
pub fn active_job_count() -> usize {
    jobs().lock().len()
}

/// Spawns a single FFmpeg remux copy process for `stream` to `out_path` for `duration_secs`.
fn spawn_ffmpeg_record(
    ffmpeg_bin: &str,
    stream: &ChannelStreamRecord,
    out_path: &Path,
    duration_secs: i64,
) -> Result<Child> {
    let s = store::settings_snapshot();
    let udpxy = (!s.udpxy_url.trim().is_empty()).then_some(s.udpxy_url.as_str());
    let url = resolve_multicast_url(&stream.url, udpxy);

    let mut cmd = Command::new(ffmpeg_bin);
    cmd.arg("-hide_banner").arg("-loglevel").arg("error");

    if url.starts_with("http://") || url.starts_with("https://") {
        let ua = stream
            .options
            .headers
            .user_agent
            .as_deref()
            .unwrap_or(crate::http::BROWSER_UA);
        cmd.arg("-user_agent").arg(ua);

        let mut hdrs = String::new();
        if let Some(r) = &stream.options.headers.referrer {
            hdrs.push_str(&format!("Referer: {r}\r\n"));
        }
        if let Some(o) = &stream.options.headers.origin {
            hdrs.push_str(&format!("Origin: {o}\r\n"));
        }
        if let Some(c) = &stream.options.headers.cookie {
            hdrs.push_str(&format!("Cookie: {c}\r\n"));
        }
        for (k, v) in &stream.options.headers.extra {
            hdrs.push_str(&format!("{k}: {v}\r\n"));
        }
        if !hdrs.is_empty() {
            cmd.arg("-headers").arg(hdrs);
        }
        if s.auto_reconnect {
            cmd.args([
                "-reconnect",
                "1",
                "-reconnect_streamed",
                "1",
                "-reconnect_delay_max",
                "5",
            ]);
        }
    }

    cmd.arg("-i").arg(&url);
    if duration_secs > 0 {
        cmd.arg("-t").arg(duration_secs.to_string());
    }
    cmd.args(["-c", "copy", "-y"]);
    cmd.arg(out_path);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    hide_window(&mut cmd);

    cmd.spawn()
        .with_context(|| format!("failed to launch ffmpeg ({ffmpeg_bin})"))
}

/// Advances the background recording scheduler: starts due `pending` jobs and finishes expired ones.
/// Returns a short list of user-facing status notices (e.g. started / completed / error).
pub fn tick_scheduler() -> Vec<String> {
    let now = Utc::now().timestamp();
    let mut notices = Vec::new();

    // 1. Check running jobs for exit or end time
    {
        let mut map = jobs().lock();
        let ids: Vec<i64> = map.keys().copied().collect();
        for id in ids {
            let mut finished = false;
            if let Some(job) = map.get_mut(&id) {
                if now >= job.stop_ts {
                    let _ = job.child.kill();
                    let _ = job.child.wait();
                    finished = true;
                } else if let Ok(Some(_)) = job.child.try_wait() {
                    finished = true;
                }
            }
            if finished && let Some(job) = map.remove(&id) {
                update_schedule_state(id, ScheduleStatus::Done, Some(&job.output_path), None);
                notices.push(format!("Saved recording: {}", job.output_path));
            }
        }
    }

    // 2. Start any pending schedules that are due
    let pending: Vec<ScheduledRecording> = list_scheduled_recordings()
        .into_iter()
        .filter(|r| r.status_enum() == ScheduleStatus::Pending)
        .collect();

    for rec in pending {
        if now >= rec.stop_ts {
            update_schedule_state(rec.id, ScheduleStatus::Failed, None, Some("Missed schedule window"));
            continue;
        }
        if now < rec.start_ts {
            continue;
        }
        if jobs().lock().contains_key(&rec.id) {
            continue;
        }

        let Some(ffmpeg_bin) = ffmpeg_path() else {
            update_schedule_state(
                rec.id,
                ScheduleStatus::Failed,
                None,
                Some("FFmpeg not found (configure FFmpeg in Settings -> Player)"),
            );
            notices.push(format!(
                "Scheduled recording '{}' skipped: FFmpeg not found",
                rec.title
            ));
            continue;
        };

        let Some(ch) = iptv_store::find_channel_by_key(&rec.channel_key) else {
            update_schedule_state(rec.id, ScheduleStatus::Failed, None, Some("Channel not found"));
            continue;
        };
        let streams = iptv_store::playable_channel_streams(ch.id);
        let idx = iptv_store::preferred_stream_index(&streams, ch.last_stream_key.as_deref());
        let Some(stream) = streams.get(idx) else {
            update_schedule_state(rec.id, ScheduleStatus::Failed, None, Some("No stream URL"));
            continue;
        };

        let s = store::settings_snapshot();
        let out_path = build_recording_path(
            &recordings_dir(),
            &s.recording_template,
            &rec.channel_name,
            Some(&rec.title),
            &s.recording_format,
        );
        let remaining = (rec.stop_ts - now).max(10);
        match spawn_ffmpeg_record(&ffmpeg_bin, stream, &out_path, remaining) {
            Ok(child) => {
                let path_str = out_path.to_string_lossy().into_owned();
                update_schedule_state(rec.id, ScheduleStatus::Recording, Some(&path_str), None);
                jobs().lock().insert(
                    rec.id,
                    ActiveJob {
                        child,
                        stop_ts: rec.stop_ts,
                        output_path: path_str,
                    },
                );
                notices.push(format!("Scheduled recording started: {} ({})", rec.title, rec.channel_name));
            }
            Err(e) => {
                update_schedule_state(rec.id, ScheduleStatus::Failed, None, Some(&e.to_string()));
                notices.push(format!("Scheduled recording failed: {e}"));
            }
        }
    }

    notices
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_recording_filenames_and_sanitizes_invalid_chars() {
        let dir = PathBuf::from("recordings");
        let p = build_recording_path(
            &dir,
            "{channel}_{title}_{date}",
            "VTV1: HD/FHD?",
            Some("Thời sự 19h *Live*"),
            "mp4",
        );
        let name = p.file_name().unwrap().to_string_lossy();
        assert!(name.ends_with(".mp4"));
        assert!(!name.contains(':'));
        assert!(!name.contains('?'));
        assert!(!name.contains('*'));
        assert!(name.starts_with("VTV1_ HD_FHD__Thời sự 19h _Live__"));
    }

    #[test]
    fn persists_and_validates_scheduled_recordings_in_sqlite() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(RECORDING_TABLES).unwrap();
        assert!(add_scheduled_recording_in(&conn, "k1", "VTV1", "Bad", 200, 100).is_err());
        let id = add_scheduled_recording_in(&conn, "k1", "VTV1", "News 19h", 1000, 4600).unwrap();
        let list = list_scheduled_recordings_in(&conn);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, id);
        assert_eq!(list[0].status_enum(), ScheduleStatus::Pending);
    }
}

