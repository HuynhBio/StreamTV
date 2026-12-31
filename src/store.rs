//! Persistent storage: atomic `settings.json` + self-healing SQLite (`streamtv.db`) + Portable mode.
use crate::i18n::AppLanguage;
use anyhow::Result;
use parking_lot::{Mutex, RwLock};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

/// Interface scale (1.0 = 100%): smallest, largest, step and default.
pub const UI_SCALE_MIN: f32 = 0.5;
pub const UI_SCALE_MAX: f32 = 1.5;
pub const UI_SCALE_STEP: f32 = 0.05;
pub const UI_SCALE_DEFAULT: f32 = 1.0;

/// Snaps `cur` to the `UI_SCALE_STEP` grid, moves `steps`, and clamps to `[UI_SCALE_MIN, UI_SCALE_MAX]`.
pub fn ui_scale_step(cur: f32, steps: i32) -> f32 {
    let step_percent = (UI_SCALE_STEP * 100.0).round() as i32;
    let percent = (cur * 100.0).round() as i32;
    let grid = ((percent as f32 / step_percent as f32).round() as i32) * step_percent;
    let lo = (UI_SCALE_MIN * 100.0).round() as i32;
    let hi = (UI_SCALE_MAX * 100.0).round() as i32;
    (grid + steps * step_percent).clamp(lo, hi) as f32 / 100.0
}

/// User-defined hex color overrides (`0xRRGGBB`) layered on top of the active UI preset.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct CustomColors {
    pub bg: Option<u32>,
    pub surface: Option<u32>,
    pub surface2: Option<u32>,
    pub border: Option<u32>,
    pub text: Option<u32>,
    pub accent: Option<u32>,
}

impl CustomColors {
    pub fn is_empty(&self) -> bool {
        self.bg.is_none()
            && self.surface.is_none()
            && self.surface2.is_none()
            && self.border.is_none()
            && self.text.is_none()
            && self.accent.is_none()
    }
}

/// Formats `0xRRGGBB` as `#RRGGBB`.
pub fn format_hex_color(hex: u32) -> String {
    format!("#{:06X}", hex & 0x00FF_FFFF)
}

fn default_opacity() -> f32 {
    1.0
}

/// A user-created UI layout profile pairing a base built-in layout (`obsidian`/`glass`/`matte`/`tiling`)
/// with its own isolated custom colors and per-layer opacity so built-in presets remain untouched.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CustomLayout {
    pub id: String,
    pub name: String,
    pub base_preset: String,
    pub glass_tint: String,
    pub tiling_palette: String,
    /// Legacy v1 6-slot hex colors (migrated automatically into `theme_colors` when present).
    pub colors: CustomColors,
    /// Full 10-slot RGBA hex overrides (`#RRGGBB` / `#RRGGBBAA`).
    pub theme_colors: crate::theme::ThemeColors,
    /// Global window/surface opacity (`0.0..=1.0`, default `1.0`).
    #[serde(default = "default_opacity")]
    pub background_opacity: f32,
    /// Optional per-layer opacity overrides (`0.0..=1.0`).
    pub layer_opacity: crate::theme::LayerOpacity,
}

impl Default for CustomLayout {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: "Custom".into(),
            base_preset: "obsidian".into(),
            glass_tint: "adaptive".into(),
            tiling_palette: "catppuccin".into(),
            colors: CustomColors::default(),
            theme_colors: crate::theme::ThemeColors::default(),
            background_opacity: 1.0,
            layer_opacity: crate::theme::LayerOpacity::default(),
        }
    }
}

impl CustomLayout {
    /// Returns the resolved 10-slot `ThemeColors`, seamlessly falling back to legacy `colors`.
    pub fn resolved_theme_colors(&self) -> crate::theme::ThemeColors {
        if !self.theme_colors.is_empty() {
            self.theme_colors.clone()
        } else if !self.colors.is_empty() {
            crate::theme::ThemeColors::from_legacy(&self.colors)
        } else {
            crate::theme::ThemeColors::default()
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    // Appearance
    pub theme: String,
    /// Active UI layout & theme preset: "obsidian" | "glass" | "matte" | "tiling"
    pub ui_preset: String,
    /// Concept 2 glass tint mode: "adaptive" | "obsidian" | "midnight"
    pub glass_tint: String,
    /// Concept 5 tiling palette: "catppuccin" | "tokyo"
    pub tiling_palette: String,
    /// Legacy global custom colors (kept for backwards-compatible config loading).
    pub custom_colors: CustomColors,
    /// Active custom layout ID (`None` = clean built-in preset).
    pub active_custom_layout: Option<String>,
    /// User-created custom UI layouts (each isolated to its own base preset & colors).
    pub custom_layouts: Vec<CustomLayout>,
    pub app_language: AppLanguage,
    pub accent: u32,
    pub ui_scale: f32,
    /// UI animation preset: "standard" | "fluid" | "minimal" | "off"
    pub animations: String,
    pub minimize_to_tray: bool,
    pub always_scrollbars: bool,
    pub smooth_scrolling: bool,
    pub middle_click_scroll: bool,
    /// Sidebar placement in the IPTV layout: "left" | "right"
    pub sidebar_side: String,

    // Player
    pub volume: f64,
    pub hwdec: bool,
    pub deinterlace: bool,
    pub aspect_mode: String,
    pub eq_preset: String,
    pub double_click_fullscreen: bool,
    pub video_wheel_volume: bool,
    pub pip_always_on_top: bool,
    /// Automatically open PiP when the main window is minimized while a channel is playing.
    pub auto_pip: bool,
    pub controls_hide_ms: u64,
    pub external_player: String,
    pub ffmpeg_path: String,
    pub recording_dir: String,
    /// Filename template for recordings (placeholders: `{channel}`, `{title}`, `{date}`, `{time}`).
    pub recording_template: String,
    /// Recording container format: `"ts"` | `"mp4"` | `"mkv"`.
    pub recording_format: String,
    /// Live Timeshift RAM buffer size in MiB (16..=512).
    pub timeshift_mb: u32,

    // Network & Platform
    pub proxy: String,
    pub ipv4_only: bool,
    pub stream_timeout_secs: u32,
    pub auto_reconnect: bool,
    /// Optional UDPxy server URL (e.g. `http://192.168.1.1:4022`) to play UDP/RTP multicast over HTTP.
    pub udpxy_url: String,
    /// AceStream Engine HTTP base URL (default `http://127.0.0.1:6878`).
    pub acestream_url: String,
    /// Automatically locate and launch local AceStream Engine when playing an AceStream channel.
    pub acestream_autostart: bool,
    /// Optional custom path to `ace_engine.exe` / `acestreamengine`.
    pub acestream_path: String,
    /// Linux display server preference: "auto" | "wayland" | "x11"
    pub display_server: String,

    // EPG & Channel management
    /// Global EPG time shift in hours (-12..=+12).
    pub epg_offset_hours: i32,
    /// Show the right-side EPG schedule panel alongside the TV video player.
    pub show_epg_panel: bool,
    /// Hide channels marked as dead by Stream Health Check.
    pub hide_dead_channels: bool,
    /// Hide channels marked as slow by Stream Health Check.
    pub hide_slow_channels: bool,

    // Shortcuts: action id -> canonical binding ("" = unassigned)
    pub shortcuts: HashMap<String, String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: "dark".into(),
            ui_preset: "obsidian".into(),
            glass_tint: "adaptive".into(),
            tiling_palette: "catppuccin".into(),
            custom_colors: CustomColors::default(),
            active_custom_layout: None,
            custom_layouts: Vec::new(),
            app_language: AppLanguage::default(),
            accent: 0x3EA6FF,
            ui_scale: UI_SCALE_DEFAULT,
            animations: "standard".into(),
            minimize_to_tray: false,
            always_scrollbars: false,
            smooth_scrolling: true,
            middle_click_scroll: true,
            sidebar_side: "left".into(),
            volume: 80.0,
            hwdec: true,
            deinterlace: true,
            aspect_mode: "original".into(),
            eq_preset: "flat".into(),
            double_click_fullscreen: true,
            video_wheel_volume: true,
            pip_always_on_top: true,
            auto_pip: true,
            controls_hide_ms: 2500,
            external_player: String::new(),
            ffmpeg_path: String::new(),
            recording_dir: String::new(),
            recording_template: "{channel}_{date}_{time}".into(),
            recording_format: "ts".into(),
            timeshift_mb: 128,
            proxy: String::new(),
            ipv4_only: false,
            stream_timeout_secs: 8,
            auto_reconnect: true,
            udpxy_url: String::new(),
            acestream_url: "http://127.0.0.1:6878".into(),
            acestream_autostart: true,
            acestream_path: String::new(),
            display_server: "auto".into(),
            epg_offset_hours: 0,
            show_epg_panel: true,
            hide_dead_channels: false,
            hide_slow_channels: false,
            shortcuts: HashMap::new(),
        }
    }
}

impl Settings {
    /// Returns the currently active custom layout, if any.
    pub fn active_custom_layout_ref(&self) -> Option<&CustomLayout> {
        let id = self.active_custom_layout.as_deref()?;
        self.custom_layouts.iter().find(|l| l.id == id)
    }

    /// Returns a mutable reference to the currently active custom layout, if any.
    pub fn active_custom_layout_mut(&mut self) -> Option<&mut CustomLayout> {
        let id = self.active_custom_layout.clone()?;
        self.custom_layouts.iter_mut().find(|l| l.id == id)
    }

    /// Returns the legacy color overrides effective for the current layout.
    #[allow(dead_code)]
    pub fn effective_custom_colors(&self) -> CustomColors {
        self.active_custom_layout_ref()
            .map(|l| l.colors.clone())
            .unwrap_or_default()
    }

    /// Returns the 10-slot RGBA theme colors effective for the current layout
    /// (always empty on built-in presets so built-in presets stay untouched).
    pub fn effective_theme_colors(&self) -> crate::theme::ThemeColors {
        self.active_custom_layout_ref()
            .map(CustomLayout::resolved_theme_colors)
            .unwrap_or_default()
    }

    /// Returns `(background_opacity, layer_opacity)` effective for the current layout
    /// (always `(1.0, default)` on built-in presets).
    pub fn effective_opacity(&self) -> (f32, crate::theme::LayerOpacity) {
        self.active_custom_layout_ref()
            .map(|l| {
                (
                    crate::theme::clamp_bg_opacity(l.background_opacity),
                    l.layer_opacity.clamped(),
                )
            })
            .unwrap_or((1.0, crate::theme::LayerOpacity::default()))
    }

    fn next_custom_layout_id(&self) -> String {
        let mut n = self.custom_layouts.len() + 1;
        loop {
            let candidate = format!("custom-{n}");
            if !self.custom_layouts.iter().any(|l| l.id == candidate) {
                return candidate;
            }
            n += 1;
        }
    }

    fn unique_custom_layout_name(&self, desired: &str) -> String {
        let base = desired.trim();
        let base = if base.is_empty() { "Custom" } else { base };
        if !self
            .custom_layouts
            .iter()
            .any(|l| l.name.eq_ignore_ascii_case(base))
        {
            return base.to_string();
        }
        let mut n = 2usize;
        loop {
            let cand = format!("{base} {n}");
            if !self
                .custom_layouts
                .iter()
                .any(|l| l.name.eq_ignore_ascii_case(&cand))
            {
                return cand;
            }
            n += 1;
        }
    }

    /// Ensures an active custom layout exists for color customization.
    /// - If a custom layout is already active, returns it (`created = false`).
    /// - If a built-in preset is active, auto-creates a new custom layout cloned from the
    ///   current preset (leaving the built-in preset untouched), activates it, and returns `created = true`.
    pub fn ensure_active_custom_layout(
        &mut self,
        base_label: &str,
        suffix: &str,
    ) -> (&mut CustomLayout, bool) {
        if let Some(active_id) = self.active_custom_layout.as_deref()
            && let Some(pos) = self.custom_layouts.iter().position(|l| l.id == active_id)
        {
            return (&mut self.custom_layouts[pos], false);
        }
        let id = self.next_custom_layout_id();
        let desired_name = if suffix.trim().is_empty() {
            format!("{base_label} · Custom")
        } else {
            format!("{base_label} · {}", suffix.trim())
        };
        let name = self.unique_custom_layout_name(&desired_name);
        let layout = CustomLayout {
            id: id.clone(),
            name,
            base_preset: self.ui_preset.clone(),
            glass_tint: self.glass_tint.clone(),
            tiling_palette: self.tiling_palette.clone(),
            colors: CustomColors::default(),
            theme_colors: crate::theme::ThemeColors::default(),
            background_opacity: 1.0,
            layer_opacity: crate::theme::LayerOpacity::default(),
        };
        self.custom_layouts.push(layout);
        self.active_custom_layout = Some(id);
        let last = self.custom_layouts.len() - 1;
        (&mut self.custom_layouts[last], true)
    }

    /// Appends a new custom layout (e.g. from legacy v1 JSON import) and activates it.
    #[allow(dead_code)]
    pub fn add_custom_layout(
        &mut self,
        name: String,
        base_preset: String,
        glass_tint: String,
        tiling_palette: String,
        colors: CustomColors,
    ) -> &CustomLayout {
        let theme_colors = crate::theme::ThemeColors::from_legacy(&colors);
        self.add_custom_layout_v2(
            name,
            base_preset,
            glass_tint,
            tiling_palette,
            theme_colors,
            1.0,
            crate::theme::LayerOpacity::default(),
        )
    }

    /// Appends a new custom layout (with full 10-slot RGBA colors and per-layer opacity) and activates it.
    #[allow(clippy::too_many_arguments)]
    pub fn add_custom_layout_v2(
        &mut self,
        name: String,
        base_preset: String,
        glass_tint: String,
        tiling_palette: String,
        theme_colors: crate::theme::ThemeColors,
        background_opacity: f32,
        layer_opacity: crate::theme::LayerOpacity,
    ) -> &CustomLayout {
        let id = self.next_custom_layout_id();
        let unique_name = self.unique_custom_layout_name(&name);
        let layout = CustomLayout {
            id: id.clone(),
            name: unique_name,
            base_preset: base_preset.clone(),
            glass_tint: glass_tint.clone(),
            tiling_palette: tiling_palette.clone(),
            colors: CustomColors::default(),
            theme_colors,
            background_opacity: crate::theme::clamp_bg_opacity(background_opacity),
            layer_opacity: layer_opacity.clamped(),
        };
        self.custom_layouts.push(layout);
        self.ui_preset = base_preset;
        self.glass_tint = glass_tint;
        self.tiling_palette = tiling_palette;
        self.active_custom_layout = Some(id);
        self.custom_layouts.last().expect("just pushed")
    }

    /// Deletes a custom layout by ID. If it was active, cleanly reverts to its built-in base preset.
    pub fn delete_custom_layout(&mut self, id: &str) -> bool {
        let Some(pos) = self.custom_layouts.iter().position(|l| l.id == id) else {
            return false;
        };
        let removed = self.custom_layouts.remove(pos);
        if self.active_custom_layout.as_deref() == Some(id) {
            self.active_custom_layout = None;
            self.ui_preset = removed.base_preset;
        }
        true
    }
}

fn settings_lock() -> &'static RwLock<Arc<Settings>> {
    static S: OnceLock<RwLock<Arc<Settings>>> = OnceLock::new();
    S.get_or_init(|| {
        let mut s = load_settings();
        normalize_settings(&mut s);
        RwLock::new(Arc::new(s))
    })
}

fn settings_file() -> PathBuf {
    data_dir().join("settings.json")
}

fn window_placement_file() -> PathBuf {
    data_dir().join("window.json")
}

/// Reads saved window placement directly from `window.json` without opening SQLite.
pub fn load_window_placement_json() -> Option<String> {
    std::fs::read_to_string(window_placement_file()).ok()
}

/// Atomically persists window placement to `window.json` without touching SQLite.
pub fn save_window_placement_json(raw: &str) {
    let _ = atomic_write_file(&window_placement_file(), raw.as_bytes());
}

/// Settings live in `settings.json` (written atomically) so startup reads zero SQLite tables.
fn load_settings() -> Settings {
    let from_file = std::fs::read_to_string(settings_file())
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .filter(|v| v.is_object());
    let Some(raw) = from_file else {
        return Settings::default();
    };
    settings_from_value(raw)
}

/// Builds settings from stored JSON, keeping every field that parses cleanly.
pub(crate) fn settings_from_value(raw: serde_json::Value) -> Settings {
    if let Ok(s) = serde_json::from_value::<Settings>(raw.clone()) {
        return s;
    }
    let serde_json::Value::Object(stored) = raw else {
        return Settings::default();
    };
    let Ok(serde_json::Value::Object(mut merged)) = serde_json::to_value(Settings::default())
    else {
        return Settings::default();
    };
    for (k, v) in stored {
        if !merged.contains_key(&k) {
            continue;
        }
        let prev = merged.insert(k.clone(), v);
        if serde_json::from_value::<Settings>(serde_json::Value::Object(merged.clone())).is_err()
            && let Some(p) = prev
        {
            merged.insert(k, p);
        }
    }
    serde_json::from_value(serde_json::Value::Object(merged)).unwrap_or_default()
}

/// Atomically writes `bytes` to `dest` via a unique sibling temp file and OS-level replace
/// (never deletes `dest` prior to rename, preventing data loss on crash or concurrent writes).
pub fn atomic_write_file(dest: &std::path::Path, bytes: &[u8]) -> Result<()> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(1);

    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let id = SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let name = dest
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".into());
    let tmp = dest.with_file_name(format!(".{name}.{pid}.{id}.tmp"));
    std::fs::write(&tmp, bytes)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn MoveFileExW(existing: *const u16, new: *const u16, flags: u32) -> i32;
        }
        const MOVEFILE_REPLACE_EXISTING: u32 = 0x1;
        const MOVEFILE_WRITE_THROUGH: u32 = 0x8;
        let src: Vec<u16> = tmp.as_os_str().encode_wide().chain(Some(0)).collect();
        let dst: Vec<u16> = dest.as_os_str().encode_wide().chain(Some(0)).collect();
        // SAFETY: Both paths are valid NUL-terminated UTF-16 strings for the duration of the call.
        let ok = unsafe {
            MoveFileExW(
                src.as_ptr(),
                dst.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        };
        if ok == 0 {
            let err = std::io::Error::last_os_error();
            let _ = std::fs::remove_file(&tmp);
            return Err(err.into());
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        if let Err(e) = std::fs::rename(&tmp, dest) {
            let _ = std::fs::remove_file(&tmp);
            return Err(e.into());
        }
        Ok(())
    }
}

fn write_settings_file(s: &Settings) -> Result<()> {
    let path = settings_file();
    atomic_write_file(&path, &serde_json::to_vec_pretty(s)?)
}

fn normalize_settings(s: &mut Settings) {
    if !s.ui_scale.is_finite() || s.ui_scale == 0.0 {
        s.ui_scale = UI_SCALE_DEFAULT;
    }
    s.ui_scale = s.ui_scale.clamp(UI_SCALE_MIN, UI_SCALE_MAX);
    if !s.volume.is_finite() {
        s.volume = 80.0;
    }
    s.volume = s.volume.clamp(0.0, 150.0);
    s.stream_timeout_secs = s.stream_timeout_secs.clamp(3, 60);
    s.epg_offset_hours = s.epg_offset_hours.clamp(-12, 12);
    s.timeshift_mb = s.timeshift_mb.clamp(16, 512);
    if !matches!(s.recording_format.as_str(), "ts" | "mp4" | "mkv") {
        s.recording_format = "ts".into();
    }
}

pub fn settings_snapshot() -> Arc<Settings> {
    settings_lock().read().clone()
}

pub fn update_settings(f: impl FnOnce(&mut Settings)) {
    static WRITE: Mutex<()> = Mutex::new(());
    let _w = WRITE.lock();
    let mut s = (*settings_snapshot()).clone();
    f(&mut s);
    normalize_settings(&mut s);
    let _ = write_settings_file(&s);
    if is_db_ready() {
        let _ = save_setting_json("settings", &s);
    }
    *settings_lock().write() = Arc::new(s);
}

/// Whether libmpv can use this proxy directly (libmpv natively supports HTTP proxies).
pub fn mpv_http_proxy(p: &str) -> bool {
    let p = p.trim().to_ascii_lowercase();
    p.starts_with("http://") || p.starts_with("https://")
}

pub fn proxy_setting() -> Option<String> {
    let p = settings_snapshot().proxy.clone();
    (!p.trim().is_empty()).then_some(p)
}

#[cfg(unix)]
fn make_private(dir: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    if let Ok(entries) = std::fs::read_dir(dir) {
        for e in entries.flatten() {
            if e.file_type().is_ok_and(|t| t.is_file()) {
                let _ =
                    std::fs::set_permissions(e.path(), std::fs::Permissions::from_mode(0o600));
            }
        }
    }
}

#[cfg(not(unix))]
fn make_private(_dir: &std::path::Path) {}

/// The executable's directory when `streamtv.portable` sits beside it.
pub fn portable_root_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    dir.join("streamtv.portable")
        .is_file()
        .then(|| dir.to_path_buf())
}

pub fn is_portable() -> bool {
    portable_root_dir().is_some()
}

pub fn data_dir() -> PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        if let Some(d) = std::env::var_os("STREAMTV_DATA_DIR").filter(|d| !d.is_empty()) {
            let d = PathBuf::from(d);
            let _ = std::fs::create_dir_all(&d);
            make_private(&d);
            return d;
        }
        #[cfg(test)]
        {
            let d = std::env::temp_dir().join(format!("streamtv-test-{}", std::process::id()));
            let _ = std::fs::create_dir_all(&d);
            d
        }
        #[cfg(not(test))]
        {
            system_data_dir()
        }
    })
    .clone()
}

/// Dedicated managed storage root for locally saved copies of imported playlists & EPG feeds.
pub fn sources_store_dir() -> PathBuf {
    let d = data_dir().join("sources");
    let _ = std::fs::create_dir_all(&d);
    d
}

/// Dedicated managed directory for saved playlist files (`.m3u`, `.m3u8`, `.txt`).
pub fn playlists_store_dir() -> PathBuf {
    let d = sources_store_dir().join("playlists");
    let _ = std::fs::create_dir_all(&d);
    d
}

/// Dedicated managed directory for saved EPG XMLTV files (`.xml`, `.xml.gz`).
pub fn epg_store_dir() -> PathBuf {
    let d = sources_store_dir().join("epg");
    let _ = std::fs::create_dir_all(&d);
    d
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// Atomically writes `bytes` into `dir` using a deterministic safe filename derived from `key`
/// and `preferred_name` + `ext`, returning the managed file path.
pub fn save_managed_file(
    dir: &std::path::Path,
    key: &str,
    preferred_name: &str,
    ext: &str,
    bytes: &[u8],
) -> Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let safe = crate::iptv::record::sanitize_filename(preferred_name);
    let short: String = safe.chars().take(48).collect();
    let hash = fnv1a64(key.as_bytes());
    let clean_ext = ext.trim().trim_start_matches('.');
    let file_name = if clean_ext.is_empty() {
        format!("{short}_{hash:016x}")
    } else {
        format!("{short}_{hash:016x}.{clean_ext}")
    };
    let dest = dir.join(file_name);
    atomic_write_file(&dest, bytes)?;
    Ok(dest)
}

/// Removes a managed file only if it lives inside `allowed_dir` (never deletes arbitrary user files).
pub fn remove_managed_file(path: &std::path::Path, allowed_dir: &std::path::Path) {
    let Ok(p_canon) = std::fs::canonicalize(path) else {
        return;
    };
    let Ok(d_canon) = std::fs::canonicalize(allowed_dir) else {
        return;
    };
    if p_canon.starts_with(&d_canon) && p_canon.is_file() {
        let _ = std::fs::remove_file(p_canon);
    }
}

#[cfg(not(test))]
fn system_data_dir() -> PathBuf {
    if let Some(root) = portable_root_dir() {
        let d = root.join("config");
        let _ = std::fs::create_dir_all(&d);
        make_private(&d);
        return d;
    }
    let base = dirs::data_dir().unwrap_or_else(|| PathBuf::from("."));
    let d = base.join("StreamTV");
    let _ = std::fs::create_dir_all(&d);
    make_private(&d);
    if !d.join("streamtv.db").exists() {
        let _ = std::fs::remove_file(d.join("streamtv.db-wal"));
        let _ = std::fs::remove_file(d.join("streamtv.db-shm"));
    }
    d
}

const TABLES: &str = "CREATE TABLE IF NOT EXISTS kv (key TEXT PRIMARY KEY, value TEXT NOT NULL);";

pub(crate) fn all_tables_sql() -> String {
    format!(
        "{TABLES}\n{}\n{}\n{}",
        crate::iptv::store::IPTV_TABLES,
        crate::iptv::epg::EPG_TABLES,
        crate::iptv::record::RECORDING_TABLES
    )
}

fn open_checked(path: &std::path::Path) -> Connection {
    let conn = Connection::open(path).expect("open db");
    if !check_says_damaged(conn.query_row("PRAGMA quick_check(1)", [], |r| r.get::<_, String>(0))) {
        return conn;
    }
    eprintln!("streamtv: the database failed its check, rebuilding it");
    let fresh = path.with_extension("db.rebuild");
    let _ = std::fs::remove_file(&fresh);
    if let Err(e) = rebuild_into(&conn, &fresh) {
        eprintln!("streamtv: couldn't rebuild the database: {e}");
        let _ = std::fs::remove_file(&fresh);
        return conn;
    }
    drop(conn);
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let damaged = path.with_extension(format!("db.damaged-{stamp}"));
    let side = |base: &std::path::Path, ext: &str| PathBuf::from(format!("{}{ext}", base.display()));
    let reopen = |why: &str| {
        eprintln!("streamtv: {why}; keeping the database as it is");
        Connection::open(path).expect("open db")
    };
    if std::fs::rename(path, &damaged).is_err() {
        let _ = std::fs::remove_file(&fresh);
        return reopen("couldn't move the damaged database aside");
    }
    for ext in ["-wal", "-shm"] {
        let from = side(path, ext);
        if from.exists() && std::fs::rename(&from, side(&damaged, ext)).is_err() {
            for back in ["-wal", "-shm"] {
                let _ = std::fs::rename(side(&damaged, back), side(path, back));
            }
            let _ = std::fs::rename(&damaged, path);
            let _ = std::fs::remove_file(&fresh);
            return reopen("couldn't move the damaged database's journal aside");
        }
    }
    if std::fs::rename(&fresh, path).is_err() {
        for ext in ["-wal", "-shm"] {
            let _ = std::fs::rename(side(&damaged, ext), side(path, ext));
        }
        let _ = std::fs::rename(&damaged, path);
        let _ = std::fs::remove_file(&fresh);
        return reopen("couldn't put the rebuilt database in place");
    }
    Connection::open(path).expect("open db")
}

fn check_says_damaged(result: rusqlite::Result<String>) -> bool {
    match result {
        Ok(r) => r != "ok",
        Err(rusqlite::Error::SqliteFailure(e, _)) => matches!(
            e.code,
            rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase
        ),
        Err(_) => false,
    }
}

fn rebuild_into(old: &Connection, fresh: &std::path::Path) -> Result<()> {
    let new = Connection::open(fresh)?;
    new.execute_batch(&all_tables_sql())?;
    let tables: Vec<String> = {
        let mut st = new.prepare(
            "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'",
        )?;
        st.query_map([], |r| r.get(0))?
            .filter_map(Result::ok)
            .collect()
    };
    new.execute_batch("BEGIN")?;
    for t in tables {
        let Ok(old_st) = old.prepare(&format!("SELECT * FROM \"{t}\" LIMIT 0")) else {
            continue;
        };
        let old_cols: Vec<String> = old_st.column_names().map(str::to_string).collect();
        drop(old_st);

        let Ok(new_st) = new.prepare(&format!("SELECT * FROM \"{t}\" LIMIT 0")) else {
            continue;
        };
        let new_col_set: std::collections::HashSet<String> =
            new_st.column_names().map(str::to_string).collect();
        drop(new_st);

        // Intersect columns so older/newer schemas still salvage all compatible data cleanly.
        let common: Vec<String> = old_cols
            .into_iter()
            .filter(|c| new_col_set.contains(c))
            .collect();
        if common.is_empty() {
            continue;
        }
        let n = common.len();
        let quoted: Vec<String> = common.iter().map(|c| format!("\"{c}\"")).collect();
        let cols_sql = quoted.join(",");
        let marks = vec!["?"; n].join(",");
        let insert = format!("INSERT OR IGNORE INTO \"{t}\"({cols_sql}) VALUES ({marks})");
        let select =
            format!("SELECT rowid, {cols_sql} FROM \"{t}\" NOT INDEXED WHERE rowid > ?1 ORDER BY rowid");
        let mut after = i64::MIN;
        let mut skip = 1i64;
        let mut tries = 0;
        while tries < 64 {
            let Ok(mut st) = old.prepare(&select) else {
                break;
            };
            let Ok(mut rows) = st.query([after]) else {
                break;
            };
            let mut progressed = false;
            let finished = loop {
                match rows.next() {
                    Ok(Some(r)) => {
                        let Ok(id) = r.get::<_, i64>(0) else {
                            continue;
                        };
                        after = id;
                        progressed = true;
                        let vals: Vec<rusqlite::types::Value> = (1..=n)
                            .map(|i| r.get(i).unwrap_or(rusqlite::types::Value::Null))
                            .collect();
                        let _ = new.execute(&insert, rusqlite::params_from_iter(vals));
                    }
                    Ok(None) => break true,
                    Err(_) => break false,
                }
            };
            if finished {
                break;
            }
            skip = if progressed { 1 } else { skip.saturating_mul(4) };
            after = after.saturating_add(skip);
            tries += 1;
        }
    }
    new.execute_batch("COMMIT")?;
    Ok(())
}

pub(crate) fn db() -> &'static Mutex<Connection> {
    static DB: OnceLock<Mutex<Connection>> = OnceLock::new();
    DB.get_or_init(|| {
        let db_path = data_dir().join("streamtv.db");
        let conn = open_checked(&db_path);
        conn.execute_batch(&format!(
            "PRAGMA busy_timeout=5000; PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON; PRAGMA synchronous=NORMAL; PRAGMA cache_size=-2000; PRAGMA temp_store=FILE;\n{}",
            all_tables_sql()
        ))
        .expect("init db");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&db_path, std::fs::Permissions::from_mode(0o600));
        }
        crate::iptv::store::migrate_schema(&conn);
        DB_READY.store(true, std::sync::atomic::Ordering::Release);
        Mutex::new(conn)
    })
}

static DB_READY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn is_db_ready() -> bool {
    DB_READY.load(std::sync::atomic::Ordering::Acquire)
}

/// Fast startup initialization: loads `settings.json` only, deferring SQLite open & migration.
pub fn init_settings_only() {
    let _ = settings_snapshot();
}

/// Opens SQLite and runs schema migrations (safe to call from a background executor).
pub fn init_db() {
    let _ = db();
}

/// Returns unused SQLite page-cache memory and forces `mimalloc` to purge idle arenas back to
/// the OS. Call after bulk playlist/EPG imports to keep steady-state RSS minimal.
pub fn reclaim_memory() {
    if is_db_ready() {
        let _ = db().lock().execute_batch("PRAGMA shrink_memory;");
    }
    unsafe extern "C" {
        fn mi_collect(force: bool);
    }
    // SAFETY: `mi_collect` is statically linked via the global `mimalloc` allocator and is
    // thread-safe to invoke at any time.
    unsafe {
        mi_collect(true);
    }
}

#[allow(dead_code)]
pub fn init() {
    init_settings_only();
    init_db();
}

fn load_setting_json<T: for<'de> Deserialize<'de>>(key: &str) -> Option<T> {
    let conn = db().lock();
    let v: Option<String> = conn
        .query_row("SELECT value FROM kv WHERE key=?1", [key], |r| r.get(0))
        .optional()
        .ok()
        .flatten();
    v.and_then(|s| serde_json::from_str(&s).ok())
}

fn save_setting_json<T: Serialize>(key: &str, v: &T) -> Result<()> {
    db().lock().execute(
        "INSERT INTO kv(key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        params![key, serde_json::to_string(v)?],
    )?;
    Ok(())
}

pub fn kv_get(key: &str) -> Option<String> {
    load_setting_json(key)
}

pub fn kv_set(key: &str, v: &str) {
    let _ = save_setting_json(key, &v);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_from_value_preserves_valid_fields_when_one_field_is_corrupt() {
        let raw = serde_json::json!({
            "theme": "light",
            "volume": "not-a-number",
            "hwdec": false
        });
        let s = settings_from_value(raw);
        assert_eq!(s.theme, "light");
        assert!(!s.hwdec);
        assert_eq!(s.volume, Settings::default().volume);
    }

    #[test]
    fn hex_color_formatting_works() {
        assert_eq!(format_hex_color(0x090B0E), "#090B0E");
        assert_eq!(format_hex_color(0x38BDF8), "#38BDF8");
    }

    #[test]
    fn ui_scale_steps_and_clamps() {
        assert!((ui_scale_step(1.0, 1) - 1.05).abs() < 1e-4);
        assert!((ui_scale_step(1.0, -1) - 0.95).abs() < 1e-4);
        assert!((ui_scale_step(0.5, -5) - UI_SCALE_MIN).abs() < 1e-4);
        assert!((ui_scale_step(1.5, 5) - UI_SCALE_MAX).abs() < 1e-4);
    }

    #[test]
    fn custom_layouts_stay_isolated_from_builtin_presets() {
        let mut s = Settings {
            ui_preset: "glass".into(),
            ..Settings::default()
        };
        assert!(s.effective_custom_colors().is_empty());

        // Editing a color on a built-in preset auto-creates a new custom layout
        let (layout, created) = s.ensure_active_custom_layout("Glass", "Nord");
        assert!(created);
        layout.colors.accent = Some(0x88C0D0);
        let custom_id = layout.id.clone();
        assert_eq!(s.custom_layouts.len(), 1);
        assert_eq!(s.effective_custom_colors().accent, Some(0x88C0D0));

        // Subsequent edits reuse the active custom layout instead of creating duplicates
        let (layout2, created2) = s.ensure_active_custom_layout("Glass", "Custom");
        assert!(!created2);
        layout2.colors.bg = Some(0x242933);
        assert_eq!(s.custom_layouts.len(), 1);

        // Switching to a built-in preset clears custom colors (built-in stays pure)
        s.active_custom_layout = None;
        s.ui_preset = "obsidian".into();
        assert!(s.effective_custom_colors().is_empty());

        // Importing a layout adds a second isolated custom layout and activates it
        let imported_id = s
            .add_custom_layout(
                "My Dracula".into(),
                "tiling".into(),
                "adaptive".into(),
                "tokyo".into(),
                CustomColors {
                    accent: Some(0xBD93F9),
                    ..CustomColors::default()
                },
            )
            .id
            .clone();
        assert_eq!(s.custom_layouts.len(), 2);
        assert_eq!(s.active_custom_layout.as_deref(), Some(imported_id.as_str()));
        assert_eq!(
            s.effective_theme_colors().accent.as_deref(),
            Some("#BD93F9")
        );

        // Deleting the active custom layout cleanly reverts to its base built-in preset
        assert!(s.delete_custom_layout(&imported_id));
        assert!(s.active_custom_layout.is_none());
        assert_eq!(s.ui_preset, "tiling");
        assert!(s.effective_theme_colors().is_empty());
        assert_eq!(s.custom_layouts.len(), 1);
        assert_eq!(s.custom_layouts[0].id, custom_id);
    }

    #[test]
    fn sqlite_pragmas_and_reclaim_memory_succeed() {
        init_db();
        let conn = db().lock();
        let cache_size: i64 = conn
            .query_row("PRAGMA cache_size", [], |r| r.get(0))
            .expect("cache_size");
        let temp_store: i64 = conn
            .query_row("PRAGMA temp_store", [], |r| r.get(0))
            .expect("temp_store");
        drop(conn);
        assert_eq!(cache_size, -2000);
        assert_eq!(temp_store, 1); // FILE
        reclaim_memory();
    }
}

