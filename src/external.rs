//! External media player detection/launching and FFmpeg lookup (for IPTV playback & recording).
use crate::store;
use std::process::{Command, Stdio};

/// Prevents a flashing console window when spawning helper binaries on Windows.
pub fn hide_window(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    let _ = cmd;
}

/// An external media player detected on this machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DetectedPlayer {
    pub name: &'static str,
    pub command: String,
}

fn find_on_path(bin: &str) -> Option<String> {
    let exe = if cfg!(windows) && !bin.ends_with(".exe") {
        format!("{bin}.exe")
    } else {
        bin.to_string()
    };
    let path_var = std::env::var_os("PATH")?;
    std::env::split_paths(&path_var)
        .map(|d| d.join(&exe))
        .find(|p| p.is_file())
        .map(|p| p.to_string_lossy().into_owned())
}

/// Scans standard install locations and PATH for installed desktop media players.
pub fn detect_players() -> Vec<DetectedPlayer> {
    let mut found: Vec<DetectedPlayer> = Vec::new();
    let mut push_unique = |name: &'static str, command: String| {
        if !found.iter().any(|p| p.name == name) {
            found.push(DetectedPlayer { name, command });
        }
    };

    #[cfg(windows)]
    {
        let mut roots: Vec<std::path::PathBuf> = Vec::new();
        for var in ["ProgramFiles", "ProgramFiles(x86)"] {
            if let Some(v) = std::env::var_os(var) {
                roots.push(std::path::PathBuf::from(v));
            }
        }
        let local = std::env::var_os("LOCALAPPDATA").map(std::path::PathBuf::from);
        let scoop = std::env::var_os("USERPROFILE")
            .map(|u| std::path::PathBuf::from(u).join("scoop").join("apps"));

        let check_roots = |rel: &[&str]| -> Option<String> {
            for r in &roots {
                let mut p = r.clone();
                for seg in rel {
                    p.push(seg);
                }
                if p.is_file() {
                    return Some(p.to_string_lossy().into_owned());
                }
            }
            None
        };
        let check_base = |base: &Option<std::path::PathBuf>, rel: &[&str]| -> Option<String> {
            let mut p = base.clone()?;
            for seg in rel {
                p.push(seg);
            }
            p.is_file().then(|| p.to_string_lossy().into_owned())
        };

        if let Some(p) =
            check_roots(&["VideoLAN", "VLC", "vlc.exe"]).or_else(|| find_on_path("vlc"))
        {
            push_unique("VLC", p);
        }
        if let Some(p) = check_base(&local, &["Programs", "mpv", "mpv.exe"])
            .or_else(|| check_roots(&["mpv", "mpv.exe"]))
            .or_else(|| check_base(&scoop, &["mpv", "current", "mpv.exe"]))
            .or_else(|| find_on_path("mpv"))
        {
            push_unique("mpv", p);
        }
        if let Some(p) = check_base(&local, &["Programs", "mpv.net", "mpvnet.exe"])
            .or_else(|| check_roots(&["mpv.net", "mpvnet.exe"]))
            .or_else(|| check_base(&scoop, &["mpv.net", "current", "mpvnet.exe"]))
            .or_else(|| find_on_path("mpvnet"))
        {
            push_unique("mpv.net", p);
        }
        if let Some(p) = check_roots(&["DAUM", "PotPlayer", "PotPlayerMini64.exe"])
            .or_else(|| check_roots(&["DAUM", "PotPlayer", "PotPlayerMini.exe"]))
            .or_else(|| check_roots(&["DAUM", "PotPlayer", "PotPlayer64.exe"]))
            .or_else(|| check_roots(&["DAUM", "PotPlayer", "PotPlayer.exe"]))
            .or_else(|| find_on_path("PotPlayerMini64"))
            .or_else(|| find_on_path("PotPlayerMini"))
        {
            push_unique("PotPlayer", p);
        }
        if let Some(p) = check_roots(&["MPC-HC", "mpc-hc64.exe"])
            .or_else(|| check_roots(&["MPC-HC", "mpc-hc.exe"]))
            .or_else(|| check_roots(&["K-Lite Codec Pack", "MPC-HC64", "mpc-hc64.exe"]))
            .or_else(|| check_roots(&["K-Lite Codec Pack", "MPC-HC", "mpc-hc.exe"]))
            .or_else(|| find_on_path("mpc-hc64"))
            .or_else(|| find_on_path("mpc-hc"))
        {
            push_unique("MPC-HC", p);
        }
        if let Some(p) = check_roots(&["MPC-BE x64", "mpc-be64.exe"])
            .or_else(|| check_roots(&["MPC-BE", "mpc-be.exe"]))
            .or_else(|| find_on_path("mpc-be64"))
            .or_else(|| find_on_path("mpc-be"))
        {
            push_unique("MPC-BE", p);
        }
        if let Some(p) =
            check_roots(&["SMPlayer", "smplayer.exe"]).or_else(|| find_on_path("smplayer"))
        {
            push_unique("SMPlayer", p);
        }
    }

    #[cfg(not(windows))]
    {
        for &(name, bin) in &[
            ("VLC", "vlc"),
            ("mpv", "mpv"),
            ("Celluloid", "celluloid"),
            ("SMPlayer", "smplayer"),
            ("Haruna", "haruna"),
            ("Totem", "totem"),
            ("Dragon Player", "dragon"),
        ] {
            if let Some(p) = find_on_path(bin) {
                push_unique(name, p);
            }
        }
        if find_on_path("flatpak").is_some() {
            let user_fp = std::env::var_os("HOME")
                .map(|h| std::path::PathBuf::from(h).join(".local/share/flatpak/app"));
            let sys_fp = std::path::PathBuf::from("/var/lib/flatpak/app");
            for &(name, app_id) in &[
                ("VLC (Flatpak)", "org.videolan.VLC"),
                ("mpv (Flatpak)", "io.mpv.Mpv"),
                ("Celluloid (Flatpak)", "io.github.celluloid_player.Celluloid"),
                ("SMPlayer (Flatpak)", "info.smplayer.SMPlayer"),
                ("Haruna (Flatpak)", "org.kde.haruna"),
            ] {
                let installed = sys_fp.join(app_id).join("current").exists()
                    || user_fp
                        .as_ref()
                        .is_some_and(|u| u.join(app_id).join("current").exists());
                if installed {
                    push_unique(name, format!("flatpak:{app_id}"));
                }
            }
        }
    }

    found
}

pub fn detect_player() -> Option<(&'static str, String)> {
    detect_players().into_iter().next().map(|p| (p.name, p.command))
}

/// Builds CLI arguments for launching an external media player on an IPTV stream URL.
pub fn build_external_args(exe: &str, url: &str, title: &str) -> Vec<String> {
    let lower = exe.to_lowercase();
    let mut args = Vec::new();
    if lower.contains("vlc") {
        args.push(format!("--meta-title={title}"));
        args.push("--".into());
        args.push(url.into());
    } else if lower.contains("celluloid") {
        args.push("--".into());
        args.push(url.into());
    } else if lower.contains("mpv") {
        args.push(format!("--force-media-title={title}"));
        args.push("--".into());
        args.push(url.into());
    } else if lower.contains("smplayer") {
        args.push("-media-title".into());
        args.push(title.into());
        args.push(url.into());
    } else {
        args.push(url.into());
    }
    args
}

fn is_valid_flatpak_app_id(app_id: &str) -> bool {
    !app_id.is_empty()
        && !app_id.starts_with('-')
        && app_id.contains('.')
        && app_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// Launches the configured (or first detected) external media player on `url`.
pub fn launch_external(url: &str, title: &str) -> anyhow::Result<String> {
    let validated = crate::iptv::m3u::validate_stream_url(url)?;
    let parsed = url::Url::parse(&validated)?;
    if !matches!(
        parsed.scheme(),
        "http" | "https" | "rtmp" | "rtmps" | "rtsp" | "rtsps" | "udp" | "rtp"
    ) {
        anyhow::bail!("unsupported stream scheme: {}", parsed.scheme());
    }
    let clean_title: String = title
        .chars()
        .filter(|&c| !c.is_control())
        .take(160)
        .collect();
    let custom = store::settings_snapshot().external_player.trim().to_string();
    let (name, exe) = if custom.is_empty() {
        match detect_player() {
            Some((n, p)) => (n.to_string(), p),
            None => anyhow::bail!("no external media player found (install VLC or mpv)"),
        }
    } else if let Some(app_id) = custom.strip_prefix("flatpak:") {
        if !is_valid_flatpak_app_id(app_id) {
            anyhow::bail!("invalid Flatpak application ID");
        }
        let n = app_id.rsplit('.').next().unwrap_or(app_id).to_string();
        (n, custom)
    } else {
        let n = std::path::Path::new(&custom)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| custom.clone());
        (n, custom)
    };

    let args = build_external_args(&exe, &validated, &clean_title);
    let mut cmd = if let Some(app_id) = exe.strip_prefix("flatpak:") {
        let mut c = Command::new("flatpak");
        c.arg("run").arg("--").arg(app_id);
        c
    } else {
        Command::new(&exe)
    };
    cmd.args(args);
    cmd.spawn().map_err(|e| anyhow::anyhow!("{name}: {e}"))?;
    Ok(name)
}

fn ffmpeg_dir() -> std::path::PathBuf {
    if let Some(root) = store::portable_root_dir() {
        return root.join("ffmpeg");
    }
    store::data_dir().join("ffmpeg")
}

/// Resolves `ffmpeg` strictly via `PATH` directories (never from the current working directory
/// on Windows, preventing CWD binary planting) and verifies it is executable.
fn ffmpeg_on_system_path() -> Option<String> {
    static ON_PATH: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    ON_PATH
        .get_or_init(|| {
            let resolved = find_on_path("ffmpeg")?;
            let mut c = Command::new(&resolved);
            c.arg("-version").stdout(Stdio::null()).stderr(Stdio::null());
            hide_window(&mut c);
            c.status().is_ok_and(|s| s.success()).then_some(resolved)
        })
        .clone()
}

/// FFmpeg resolver:
/// 1. Custom path from Settings (file or directory)
/// 2. Portable mode: executable directory first, then data dir, then system PATH
/// 3. Standard mode: system PATH first, then data dir, then executable directory
pub fn ffmpeg_path() -> Option<String> {
    let exe = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };
    let custom = store::settings_snapshot().ffmpeg_path.clone();
    let custom = custom.trim();
    if !custom.is_empty() {
        let p = std::path::Path::new(custom);
        let cand = if p.is_dir() { p.join(exe) } else { p.to_path_buf() };
        if cand.is_file() {
            return Some(cand.to_string_lossy().into_owned());
        }
    }
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|p| p.to_path_buf()));
    let find_in_exe_dir = || -> Option<String> {
        let d = exe_dir.as_ref()?;
        [d.join("ffmpeg").join(exe), d.join(exe)]
            .into_iter()
            .find(|p| p.is_file())
            .map(|p| p.to_string_lossy().into_owned())
    };
    let find_in_data_dir = || -> Option<String> {
        let p = ffmpeg_dir().join(exe);
        p.is_file().then(|| p.to_string_lossy().into_owned())
    };
    if store::is_portable() {
        find_in_exe_dir()
            .or_else(find_in_data_dir)
            .or_else(ffmpeg_on_system_path)
    } else {
        ffmpeg_on_system_path()
            .or_else(find_in_data_dir)
            .or_else(find_in_exe_dir)
    }
}

#[cfg(test)]
mod tests {
    use super::build_external_args;

    #[test]
    fn builds_external_player_args_for_iptv_urls() {
        let url = "http://example.com/live/ch1.m3u8";
        assert_eq!(
            build_external_args("vlc", url, "VTV1 HD"),
            vec!["--meta-title=VTV1 HD", "--", url]
        );
        assert_eq!(
            build_external_args("mpv", url, "VTV1 HD"),
            vec!["--force-media-title=VTV1 HD", "--", url]
        );
        assert_eq!(
            build_external_args("smplayer", url, "VTV1 HD"),
            vec!["-media-title", "VTV1 HD", url]
        );
    }

    #[test]
    fn validates_flatpak_app_ids_against_flag_injection() {
        assert!(super::is_valid_flatpak_app_id("org.videolan.VLC"));
        assert!(super::is_valid_flatpak_app_id("io.mpv.Mpv"));
        assert!(!super::is_valid_flatpak_app_id("--command=sh"));
        assert!(!super::is_valid_flatpak_app_id("-evil.App"));
        assert!(!super::is_valid_flatpak_app_id("nodot"));
        assert!(!super::is_valid_flatpak_app_id("org.bad/id"));
    }
}

