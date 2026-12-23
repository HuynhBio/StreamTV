//! Local HTTP Bridge for AceStream Engine (external engine + optional local auto-detect/autostart).
use crate::external::hide_window;
use crate::iptv::m3u::is_acestream_hash;
use crate::store;
use anyhow::{Result, bail};
use parking_lot::Mutex;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

const DEFAULT_BASE_URL: &str = "http://127.0.0.1:6878";
static NEXT_PID: AtomicU64 = AtomicU64::new(1);
static MANAGED_CHILD: Mutex<Option<Child>> = Mutex::new(None);

/// Active AceStream HTTP playback session (tracks `pid` for clean P2P teardown).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AceSession {
    pub base_url: String,
    pub content_id: String,
    pub pid: String,
    pub stream_url: String,
}

/// Returns the configured AceStream Engine base URL, sanitized without trailing slash.
pub fn configured_base_url() -> String {
    let raw = store::settings_snapshot().acestream_url.clone();
    sanitize_base_url(&raw).unwrap_or_else(|| DEFAULT_BASE_URL.to_string())
}

pub fn sanitize_base_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    let parsed = url::Url::parse(trimmed).ok()?;
    if matches!(parsed.scheme(), "http" | "https") && parsed.has_host() {
        Some(trimmed.to_string())
    } else {
        None
    }
}

/// Builds a stream URL and unique session PID for a validated 40-char hex AceStream ID.
pub fn build_session(base_url: &str, content_id: &str) -> Result<AceSession> {
    let id = content_id.trim().to_ascii_lowercase();
    if !is_acestream_hash(&id) {
        bail!("invalid AceStream ID (expected 40 hex characters)");
    }
    let Some(base) = sanitize_base_url(base_url) else {
        bail!("invalid AceStream Engine URL: {base_url}");
    };
    let seq = NEXT_PID.fetch_add(1, Ordering::Relaxed);
    let pid = format!("streamtv_{}_{}", std::process::id(), seq);
    let stream_url = format!("{base}/ace/getstream?id={id}&pid={pid}");
    Ok(AceSession {
        base_url: base,
        content_id: id,
        pid,
        stream_url,
    })
}

/// Checks whether the AceStream Engine responds on `base_url` within a short timeout.
pub fn is_engine_running(base_url: &str) -> bool {
    let url = format!("{}/webui/api/service?method=get_version", base_url.trim_end_matches('/'));
    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_millis(1500)))
        .http_status_as_error(false)
        .build()
        .new_agent();
    agent
        .get(&url)
        .call()
        .is_ok_and(|resp| resp.status().as_u16() < 500)
}

/// Detects a locally installed AceStream Engine binary (custom path, Portable folder, or standard OS paths).
pub fn detect_engine_binary() -> Option<PathBuf> {
    let s = store::settings_snapshot();
    let custom = s.acestream_path.trim();
    if !custom.is_empty() {
        let p = PathBuf::from(custom);
        if p.is_file() {
            return Some(p);
        }
        let exe_name = if cfg!(windows) {
            "ace_engine.exe"
        } else {
            "acestreamengine"
        };
        let nested = p.join(exe_name);
        if nested.is_file() {
            return Some(nested);
        }
    }

    if let Some(exe_dir) = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(PathBuf::from))
    {
        let exe_name = if cfg!(windows) {
            "ace_engine.exe"
        } else {
            "acestreamengine"
        };
        for cand in [
            exe_dir.join("acestream").join("engine").join(exe_name),
            exe_dir.join("acestream").join(exe_name),
        ] {
            if cand.is_file() {
                return Some(cand);
            }
        }
    }

    #[cfg(windows)]
    {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            let p = PathBuf::from(appdata)
                .join("ACEStream")
                .join("engine")
                .join("ace_engine.exe");
            if p.is_file() {
                return Some(p);
            }
        }
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            let p = PathBuf::from(local)
                .join("ACEStream")
                .join("engine")
                .join("ace_engine.exe");
            if p.is_file() {
                return Some(p);
            }
        }
    }

    #[cfg(not(windows))]
    {
        for cand in [
            "/usr/bin/acestreamengine",
            "/usr/local/bin/acestreamengine",
            "/opt/acestream/acestreamengine",
            "/snap/bin/acestreamplayer.engine",
        ] {
            let p = PathBuf::from(cand);
            if p.is_file() {
                return Some(p);
            }
        }
    }

    None
}

/// Ensures AceStream Engine is reachable (optionally starting a local binary if configured)
/// and returns a ready-to-play `AceSession`. Runs blocking I/O; call on a worker thread.
pub fn prepare_session(content_id: &str) -> Result<AceSession> {
    let base = configured_base_url();
    let session = build_session(&base, content_id)?;

    if is_engine_running(&base) {
        return Ok(session);
    }

    let s = store::settings_snapshot();
    let is_local_host = base.contains("127.0.0.1") || base.contains("localhost");
    if s.acestream_autostart && is_local_host {
        if let Some(bin) = detect_engine_binary() {
            let mut guard = MANAGED_CHILD.lock();
            let already_alive = guard
                .as_mut()
                .is_some_and(|c| c.try_wait().ok().flatten().is_none());
            if !already_alive {
                let mut cmd = Command::new(&bin);
                cmd.arg("--client-console")
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                hide_window(&mut cmd);
                if let Ok(child) = cmd.spawn() {
                    *guard = Some(child);
                }
            }
            drop(guard);

            let deadline = Instant::now() + Duration::from_secs(9);
            while Instant::now() < deadline {
                if is_engine_running(&base) {
                    return Ok(session);
                }
                std::thread::sleep(Duration::from_millis(350));
            }
        }
    }

    bail!(
        "AceStream Engine is not running at {base}. Start AceStream Engine or check Settings → Network."
    )
}

/// Stops a running AceStream P2P session in the background so switching channels frees bandwidth.
pub fn stop_session_async(session: AceSession) {
    std::thread::spawn(move || {
        let url = format!(
            "{}/ace/cmd?id={}&pid={}&method=stop",
            session.base_url, session.content_id, session.pid
        );
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(2)))
            .http_status_as_error(false)
            .build()
            .new_agent();
        let _ = agent.get(&url).call();
    });
}

/// Terminates the managed local AceStream Engine process (if StreamTV spawned it).
pub fn shutdown_managed_engine() {
    if let Some(mut child) = MANAGED_CHILD.lock().take() {
        let _ = child.kill();
        let _ = child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_valid_session_and_rejects_malformed_hashes() {
        let hash = "ec5eabe0144ccfffc337e1d6708e2afb81d0638e";
        let s = build_session("http://127.0.0.1:6878/", hash).unwrap();
        assert_eq!(s.base_url, "http://127.0.0.1:6878");
        assert!(s.stream_url.starts_with("http://127.0.0.1:6878/ace/getstream?id=ec5eabe0144ccfffc337e1d6708e2afb81d0638e&pid=streamtv_"));

        assert!(build_session("http://127.0.0.1:6878", "not-a-hash").is_err());
        assert!(build_session("http://127.0.0.1:6878", "ec5eabe0144ccfffc337e1d6708e2afb81d0638e&evil=1").is_err());
        assert!(build_session("file:///etc/passwd", hash).is_err());
    }
}

