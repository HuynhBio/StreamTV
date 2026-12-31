//! IPTV player controller: owns the `libmpv` instance, failover mirror switching,
//! `LastPlay` persistence, AceStream session lifecycle, `track-list` control, and frame delivery.
use super::mpv::{Mpv, MpvEvent, PropValue};
use super::proxy;
use super::surface::{self, NativeVideoSurface, RenderBackend};
use crate::i18n::{t as translate, tf};
use crate::iptv::acestream::{self, AceSession};
use crate::iptv::m3u::{DrmScheme, StreamKind, resolve_multicast_url};
use crate::iptv::store::{
    self as iptv_store, ChannelRecord, ChannelStreamRecord, preferred_stream_index,
};
use crate::store;
use crate::ui::{blocking, toast};
use gpui_kit::*;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct StreamHeaders {
    pub user_agent: Option<String>,
    pub referrer: Option<String>,
    pub origin: Option<String>,
    pub cookie: Option<String>,
    pub extra: Vec<(String, String)>,
}

/// Active IPTV stream / channel descriptor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StreamTarget {
    pub id: String,
    pub title: String,
    pub group: String,
    pub url: String,
    pub logo: Option<String>,
    pub headers: StreamHeaders,
    pub decryption_key: Option<String>,
    pub network_caching_ms: Option<u32>,
    pub is_acestream: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrackKind {
    Video,
    Audio,
    Sub,
}

/// A video (HLS quality variant), audio, or subtitle track reported by `libmpv`'s `track-list`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrackInfo {
    pub id: i64,
    pub kind: TrackKind,
    pub title: Option<String>,
    pub lang: Option<String>,
    pub codec: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub selected: bool,
}

impl TrackInfo {
    pub fn display_label(&self) -> String {
        match self.kind {
            TrackKind::Video => {
                if let Some(h) = self.height.filter(|&h| h > 0) {
                    if let Some(c) = &self.codec {
                        format!("{h}p ({c})")
                    } else {
                        format!("{h}p")
                    }
                } else {
                    self.title
                        .clone()
                        .or_else(|| self.codec.clone())
                        .unwrap_or_else(|| format!("Video #{}", self.id))
                }
            }
            TrackKind::Audio | TrackKind::Sub => {
                let mut parts: Vec<&str> = Vec::new();
                if let Some(t) = self.title.as_deref().filter(|s| !s.is_empty()) {
                    parts.push(t);
                }
                if let Some(l) = self.lang.as_deref().filter(|s| !s.is_empty())
                    && !parts.iter().any(|p| p.eq_ignore_ascii_case(l))
                {
                    parts.push(l);
                }
                if parts.is_empty() {
                    if let Some(c) = &self.codec {
                        format!("#{} ({c})", self.id)
                    } else {
                        format!("#{}", self.id)
                    }
                } else {
                    parts.join(" · ")
                }
            }
        }
    }
}

/// Parses `libmpv`'s JSON `track-list` property into structured tracks.
pub fn parse_track_list(raw_json: &str) -> Vec<TrackInfo> {
    let Ok(serde_json::Value::Array(items)) = serde_json::from_str::<serde_json::Value>(raw_json)
    else {
        return Vec::new();
    };
    items
        .into_iter()
        .filter_map(|v| {
            let obj = v.as_object()?;
            let id = obj.get("id")?.as_i64()?;
            let kind = match obj.get("type")?.as_str()? {
                "video" => TrackKind::Video,
                "audio" => TrackKind::Audio,
                "sub" => TrackKind::Sub,
                _ => return None,
            };
            let str_field = |k: &str| {
                obj.get(k)
                    .and_then(|x| x.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            };
            let u32_field = |k: &str| obj.get(k).and_then(|x| x.as_u64()).map(|n| n as u32);
            Some(TrackInfo {
                id,
                kind,
                title: str_field("title"),
                lang: str_field("lang"),
                codec: str_field("codec"),
                width: u32_field("demux-w"),
                height: u32_field("demux-h"),
                selected: obj
                    .get("selected")
                    .and_then(|x| x.as_bool())
                    .unwrap_or(false),
            })
        })
        .collect()
}

/// Selects the next untried failover stream index, skipping unsupported hardware-DRM streams.
pub fn next_failover_index(
    streams: &[ChannelStreamRecord],
    tried: &[usize],
    current_idx: usize,
) -> Option<usize> {
    let len = streams.len();
    if len <= 1 {
        return None;
    }
    for offset in 1..len {
        let idx = (current_idx + offset) % len;
        if tried.contains(&idx) {
            continue;
        }
        let unsupported_drm = streams[idx]
            .options
            .drm_scheme
            .is_some_and(DrmScheme::is_unsupported_hardware_drm);
        if !unsupported_drm {
            return Some(idx);
        }
    }
    None
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum KeyboardFeedback {
    Volume(f64),
    Play,
    Pause,
    Mute(bool),
}

pub const EQ_PRESETS: &[(&str, &str, &str)] = &[
    ("flat", "Off", ""),
    (
        "bass",
        "Bass boost",
        "equalizer=f=60:width_type=o:w=1.5:g=6,equalizer=f=150:width_type=o:w=1.5:g=4",
    ),
    (
        "voice",
        "Voice",
        "equalizer=f=300:width_type=o:w=1.5:g=-3,equalizer=f=1500:width_type=o:w=2:g=4,equalizer=f=3500:width_type=o:w=1.5:g=3",
    ),
    (
        "treble",
        "Treble boost",
        "equalizer=f=4000:width_type=o:w=1.5:g=4,equalizer=f=10000:width_type=o:w=1.5:g=6",
    ),
    (
        "warm",
        "Warm",
        "equalizer=f=100:width_type=o:w=1.5:g=3,equalizer=f=8000:width_type=o:w=1.5:g=-3",
    ),
];

fn eq_filter(id: &str) -> &'static str {
    EQ_PRESETS
        .iter()
        .find(|&&(k, _, _)| k == id)
        .map(|&(_, _, f)| f)
        .unwrap_or("")
}

/// Adaptive `libmpv` demuxer cache configuration: minimal RAM budget for live TV,
/// disk-backed spill for Timeshift pause/seek.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CacheOptions {
    pub max_bytes: String,
    pub max_back_bytes: String,
    pub cache_secs: String,
    pub cache_on_disk: &'static str,
    pub cache_dir: String,
}

/// Returns the on-demand disk cache directory for Timeshift spillover.
pub fn mpv_cache_dir() -> std::path::PathBuf {
    store::data_dir().join("cache")
}

/// Builds `libmpv` demuxer cache options for live playback (`timeshift_active == false`)
/// or disk-backed Timeshift (`timeshift_active == true`).
pub fn build_cache_options(
    timeshift_active: bool,
    timeshift_mb: u32,
    cache_dir: &std::path::Path,
) -> CacheOptions {
    if timeshift_active {
        let back_mb = timeshift_mb.clamp(16, 512);
        CacheOptions {
            max_bytes: "24MiB".to_string(),
            max_back_bytes: format!("{back_mb}MiB"),
            cache_secs: "1800".to_string(),
            cache_on_disk: "yes",
            cache_dir: cache_dir.to_string_lossy().into_owned(),
        }
    } else {
        CacheOptions {
            max_bytes: "12MiB".to_string(),
            max_back_bytes: "4MiB".to_string(),
            cache_secs: "30".to_string(),
            cache_on_disk: "no",
            cache_dir: String::new(),
        }
    }
}

const CROPDETECT_VF: &str = "@cropdetect:lavfi=[cropdetect=limit=24:round=2:reset=30]";

/// Returns `true` when hidden/minimized main-window video decoding should be suspended
/// (`vid=no`), preserving audio and never interrupting PiP or active `stream-record`.
pub fn should_suspend_video(window_minimized: bool, in_pip: bool, is_recording: bool) -> bool {
    window_minimized && !in_pip && !is_recording
}

/// Dedicated 60 fps video frame state, decoupled from `Player` metadata so high-frequency
/// frame updates only repaint the video canvas without waking HUD, sidebar, or titlebar observers.
#[derive(Default)]
pub struct VideoFrameState {
    pub frame: Option<Arc<RenderImage>>,
    pub auto_trim: (f32, f32),
    old_frame: Option<Arc<RenderImage>>,
}

impl VideoFrameState {
    /// Installs `next`, retaining at most one previous frame for GPUI atlas teardown.
    fn replace_frame(&mut self, next: Arc<RenderImage>) -> Option<Arc<RenderImage>> {
        self.frame
            .replace(next)
            .and_then(|prev| self.old_frame.replace(prev))
    }
}

pub struct Player {
    mpv: Option<Arc<Mpv>>,
    render_backend: RenderBackend,
    native_surface: Rc<RefCell<Option<NativeVideoSurface>>>,
    native_wid: Option<i64>,
    bound_wid: Option<i64>,
    native_gpu_disabled: bool,
    pub init_error: Option<String>,
    pub current: Option<StreamTarget>,
    pub active_channel: Option<ChannelRecord>,
    pub streams: Vec<ChannelStreamRecord>,
    pub active_stream_idx: usize,
    tried_streams: Vec<usize>,
    pub failover_notice: Option<String>,
    pub tracks: Vec<TrackInfo>,
    pub loading: bool,
    pub buffering: bool,
    pub paused: bool,
    pub eof: bool,
    pub error: Option<String>,
    pub time: f64,
    pub duration: f64,
    pub volume: f64,
    pub muted: bool,
    pub rotation: u16,
    pub fps: f64,
    pub video_size: (f64, f64),
    pub video_frame: Entity<VideoFrameState>,
    pub auto_crop: super::aspect::AutoCrop,
    pub show_stats: bool,
    pub recording_path: Option<String>,
    pub recording_started_at: Option<Instant>,
    in_pip: bool,
    video_suspended: bool,
    saved_vid_before_suspend: Option<String>,
    cropdetect_active: bool,
    cropdetect_task: Option<Task<()>>,
    standalone: bool,
    timeshift_cache_active: bool,
    load_serial: u64,
    watchdog: Option<Task<()>>,
    ace_task: Option<Task<()>>,
    active_ace: Option<AceSession>,
    keyboard_feedback: Option<(KeyboardFeedback, Task<()>)>,
    feedback_serial: u64,
    last_prop_notify: Instant,
    _event_task: Option<Task<()>>,
}

pub struct PlayerHandle(pub Entity<Player>);
impl Global for PlayerHandle {}

pub fn player(cx: &App) -> Entity<Player> {
    cx.global::<PlayerHandle>().0.clone()
}

pub fn init(cx: &mut App) {
    let active = cx.new(Player::new);
    cx.set_global(PlayerHandle(active));
}

impl Player {
    fn new(cx: &mut Context<Self>) -> Self {
        Self::new_inner(false, cx)
    }

    /// Creates a standalone `Player` with its own independent `libmpv` instance (used for preview
    /// windows so volume, playback state, and idle inhibition never interfere with the main player).
    pub fn new_standalone(cx: &mut Context<Self>) -> Self {
        Self::new_inner(true, cx)
    }

    fn new_inner(standalone: bool, cx: &mut Context<Self>) -> Self {
        let s = store::settings_snapshot();
        let video_frame = cx.new(|_| VideoFrameState::default());
        Self {
            mpv: None,
            render_backend: RenderBackend::Software,
            native_surface: Rc::new(RefCell::new(None)),
            native_wid: None,
            bound_wid: None,
            native_gpu_disabled: false,
            init_error: None,
            current: None,
            active_channel: None,
            streams: Vec::new(),
            active_stream_idx: 0,
            tried_streams: Vec::new(),
            failover_notice: None,
            tracks: Vec::new(),
            loading: false,
            buffering: false,
            paused: false,
            eof: false,
            error: None,
            time: 0.0,
            duration: 0.0,
            volume: s.volume,
            muted: false,
            rotation: 0,
            fps: 0.0,
            video_size: (0.0, 0.0),
            video_frame,
            auto_crop: super::aspect::AutoCrop::default(),
            show_stats: false,
            recording_path: None,
            recording_started_at: None,
            in_pip: false,
            video_suspended: false,
            saved_vid_before_suspend: None,
            cropdetect_active: false,
            cropdetect_task: None,
            standalone,
            timeshift_cache_active: false,
            load_serial: 0,
            watchdog: None,
            ace_task: None,
            active_ace: None,
            keyboard_feedback: None,
            feedback_serial: 0,
            last_prop_notify: Instant::now(),
            _event_task: None,
        }
    }

    pub fn mpv(&self) -> Option<Arc<Mpv>> {
        self.mpv.clone()
    }

    /// Returns the active rendering backend (`NativeGpu` or `Software`).
    pub fn render_backend(&self) -> RenderBackend {
        self.render_backend
    }

    /// Returns the single shared native child surface slot owned by this `Player`.
    /// Sharing one slot lets PiP reparent the active `NativeGpu` surface cleanly instead
    /// of creating an unattached second child window.
    pub fn native_surface_slot(&self) -> Rc<RefCell<Option<NativeVideoSurface>>> {
        self.native_surface.clone()
    }

    /// Returns the OS `wid` currently bound to the live `libmpv` instance, if any.
    pub fn bound_wid(&self) -> Option<i64> {
        self.bound_wid
    }

    /// Returns `true` after native GPU surface creation or init failed and fell back to `"sw"`.
    pub fn native_gpu_disabled(&self) -> bool {
        self.native_gpu_disabled
    }

    /// Stores the OS child surface handle (`wid`) before `libmpv` is initialized.
    pub fn set_native_wid(&mut self, wid: Option<i64>) {
        if self.mpv.is_none() {
            self.native_wid = wid;
        }
    }

    /// Records a native surface error and latches automatic fallback to `"sw"`.
    ///
    /// If `libmpv` is already running in `NativeGpu` mode, tears it down *before*
    /// dropping the child surface (so `vo=gpu` never points at a destroyed `wid`) and
    /// schedules an automatic restart of the active stream in `"sw"` mode.
    pub fn record_native_surface_error(&mut self, reason: &str, cx: &mut Context<Self>) {
        let should_restart = surface::needs_software_restart(
            self.render_backend,
            self.mpv.is_some(),
            self.current.is_some(),
        );
        if self.render_backend == RenderBackend::NativeGpu {
            // Drop `libmpv` before destroying the native child surface handle.
            self.mpv = None;
            self._event_task = None;
        }
        self.render_backend = surface::select_render_backend(true, Err(anyhow::anyhow!("{reason}")));
        self.bound_wid = None;
        self.native_wid = None;
        self.native_gpu_disabled = true;
        self.cropdetect_active = false;
        self.cropdetect_task = None;
        *self.native_surface.borrow_mut() = None;
        if crate::perf::on() {
            eprintln!("[mpv] native GPU surface unavailable ({reason}); falling back to sw");
        }
        if should_restart {
            cx.spawn(async move |this, cx| {
                let _ = this.update(cx, |p, cx| {
                    if let Some(target) = p.current.clone() {
                        p.play_target(target, cx);
                    }
                });
            })
            .detach();
        }
    }

    pub fn is_live(&self) -> bool {
        self.current.is_some() && self.duration <= 0.0
    }

    pub fn is_recording(&self) -> bool {
        self.recording_path.is_some()
    }

    pub fn recording_elapsed_secs(&self) -> u64 {
        self.recording_started_at
            .map(|t| t.elapsed().as_secs())
            .unwrap_or(0)
    }

    pub fn feedback(&self) -> Option<(KeyboardFeedback, u64)> {
        self.keyboard_feedback
            .as_ref()
            .map(|(fb, _)| (*fb, self.feedback_serial))
    }

    pub fn active_source_name(&self) -> Option<&str> {
        self.streams
            .get(self.active_stream_idx)
            .map(|s| s.source_name.as_str())
    }

    pub fn video_tracks(&self) -> Vec<&TrackInfo> {
        self.tracks
            .iter()
            .filter(|t| t.kind == TrackKind::Video)
            .collect()
    }

    pub fn audio_tracks(&self) -> Vec<&TrackInfo> {
        self.tracks
            .iter()
            .filter(|t| t.kind == TrackKind::Audio)
            .collect()
    }

    pub fn sub_tracks(&self) -> Vec<&TrackInfo> {
        self.tracks
            .iter()
            .filter(|t| t.kind == TrackKind::Sub)
            .collect()
    }

    pub fn active_codec_summary(&self) -> String {
        let vcodec = self
            .tracks
            .iter()
            .find(|t| t.kind == TrackKind::Video && t.selected)
            .and_then(|t| t.codec.as_deref());
        let acodec = self
            .tracks
            .iter()
            .find(|t| t.kind == TrackKind::Audio && t.selected)
            .and_then(|t| t.codec.as_deref());
        match (vcodec, acodec) {
            (Some(v), Some(a)) => format!("{v}/{a}"),
            (Some(v), None) => v.to_string(),
            (None, Some(a)) => a.to_string(),
            (None, None) => String::new(),
        }
    }

    pub fn show_keyboard_feedback(&mut self, fb: KeyboardFeedback, cx: &mut Context<Self>) {
        self.feedback_serial = self.feedback_serial.wrapping_add(1);
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(850))
                .await;
            let _ = this.update(cx, |p, cx| {
                p.keyboard_feedback = None;
                cx.notify();
            });
        });
        self.keyboard_feedback = Some((fb, task));
        cx.notify();
    }

    fn stop_active_ace(&mut self) {
        self.ace_task = None;
        if let Some(session) = self.active_ace.take() {
            acestream::stop_session_async(session);
        }
    }

    fn ensure_mpv(&mut self, cx: &mut Context<Self>) -> Option<Arc<Mpv>> {
        if let Some(m) = &self.mpv {
            return Some(m.clone());
        }
        let s = store::settings_snapshot();
        let deinterlace = if s.deinterlace { "yes" } else { "no" };
        let timeout = s.stream_timeout_secs.to_string();
        let vol = format!("{:.0}", self.volume);
        let af = eq_filter(&s.eq_preset);
        let cache = build_cache_options(false, s.timeshift_mb, &mpv_cache_dir());

        let mut base_opts: Vec<(&str, &str)> = vec![
            ("deinterlace", deinterlace),
            ("keep-open", "yes"),
            ("cache", "yes"),
            ("cache-secs", &cache.cache_secs),
            ("cache-on-disk", cache.cache_on_disk),
            ("demuxer-max-bytes", &cache.max_bytes),
            ("demuxer-max-back-bytes", &cache.max_back_bytes),
            ("demuxer-lavf-probesize", "524288"),
            ("demuxer-lavf-analyzeduration", "0.8"),
            ("network-timeout", &timeout),
            ("volume", &vol),
            ("volume-max", "150"),
            ("osc", "no"),
            ("osd-level", "0"),
            ("terminal", "no"),
        ];
        if !af.is_empty() {
            base_opts.push(("af", af));
        }
        if s.auto_reconnect {
            base_opts.push((
                "stream-lavf-o",
                "reconnect=1,reconnect_streamed=1,reconnect_delay_max=5",
            ));
        }

        let (tx, mut rx) = futures::channel::mpsc::unbounded::<MpvEvent>();
        let tx_native = tx.clone();
        let mut init_res: Option<anyhow::Result<Arc<Mpv>>> = None;
        let native_candidate =
            (!self.native_gpu_disabled && surface::native_gpu_requested())
                .then_some(self.native_wid)
                .flatten();
        let mut bound_wid = None;
        if let Some(wid) = native_candidate {
            let mut gpu_opts = base_opts.clone();
            gpu_opts.push(("vo", "gpu"));
            gpu_opts.push(("gpu-context", surface::native_gpu_context()));
            gpu_opts.push((
                "hwdec",
                surface::hwdec_option(RenderBackend::NativeGpu, s.hwdec),
            ));
            match Mpv::new_native(&gpu_opts, wid, move |ev| {
                let _ = tx_native.unbounded_send(ev);
            }) {
                Ok(m) => {
                    self.render_backend = surface::select_render_backend(true, Ok(()));
                    bound_wid = Some(wid);
                    init_res = Some(Ok(m));
                }
                Err(e) => {
                    self.record_native_surface_error(&e.to_string(), cx);
                }
            }
        }
        let init_res = init_res.unwrap_or_else(|| {
            self.render_backend = RenderBackend::Software;
            bound_wid = None;
            let mut sw_opts = base_opts;
            sw_opts.push(("vo", "libmpv"));
            sw_opts.push((
                "hwdec",
                surface::hwdec_option(RenderBackend::Software, s.hwdec),
            ));
            Mpv::new(&sw_opts, move |ev| {
                let _ = tx.unbounded_send(ev);
            })
        });
        match init_res {
            Ok(m) => {
                self.render_backend = m.backend();
                self.bound_wid = bound_wid;
                self.init_error = None;
                self.timeshift_cache_active = false;
                self.cropdetect_active = false;
                self.cropdetect_task = None;
                self.mpv = Some(m.clone());
                self._event_task = Some(cx.spawn(async move |this, cx| {
                    use futures::StreamExt;
                    while let Some(ev) = rx.next().await {
                        let keep = this
                            .update(cx, |p, cx| p.handle_event(ev, cx))
                            .is_ok();
                        if !keep {
                            break;
                        }
                    }
                }));
                self.sync_aspect_mode(cx);
                Some(m)
            }
            Err(e) => {
                let msg = e.to_string();
                self.init_error = Some(msg.clone());
                self.error = Some(msg);
                cx.notify();
                None
            }
        }
    }

    /// Dynamically switches `libmpv` between minimal live RAM buffering (`timeshift_active == false`)
    /// and disk-backed Timeshift buffering (`timeshift_active == true`).
    pub fn apply_adaptive_cache(&mut self, timeshift_active: bool) {
        if self.timeshift_cache_active == timeshift_active {
            return;
        }
        let Some(mpv) = &self.mpv else {
            return;
        };
        let s = store::settings_snapshot();
        let dir = mpv_cache_dir();
        if timeshift_active {
            let _ = std::fs::create_dir_all(&dir);
        }
        let opts = build_cache_options(timeshift_active, s.timeshift_mb, &dir);
        if timeshift_active {
            if !opts.cache_dir.is_empty() {
                mpv.set("demuxer-cache-dir", &opts.cache_dir);
            }
            mpv.set("demuxer-max-bytes", &opts.max_bytes);
            mpv.set("demuxer-max-back-bytes", &opts.max_back_bytes);
            mpv.set("cache-secs", &opts.cache_secs);
            mpv.set("cache-on-disk", opts.cache_on_disk);
        } else {
            mpv.set("cache-on-disk", opts.cache_on_disk);
            mpv.set("demuxer-max-bytes", &opts.max_bytes);
            mpv.set("demuxer-max-back-bytes", &opts.max_back_bytes);
            mpv.set("cache-secs", &opts.cache_secs);
        }
        self.timeshift_cache_active = timeshift_active;
    }

    fn arm_watchdog(&mut self, serial: u64, timeout_secs: u32, cx: &mut Context<Self>) {
        let dur = Duration::from_secs(u64::from(timeout_secs.clamp(4, 45)));
        self.watchdog = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(dur).await;
            let _ = this.update(cx, |p, cx| {
                if p.load_serial != serial || !p.loading {
                    return;
                }
                p.handle_stream_failure(
                    format!("Stream timed out after {timeout_secs}s"),
                    cx,
                );
            });
        }));
    }

    fn refresh_tracks(&mut self) {
        if let Some(mpv) = &self.mpv
            && let Some(raw) = mpv.get_string("track-list")
        {
            self.tracks = parse_track_list(&raw);
        }
    }

    fn persist_last_play_success(&self) {
        if let Some(ch) = &self.active_channel
            && let Some(st) = self.streams.get(self.active_stream_idx)
        {
            let _ = iptv_store::record_last_play(&ch.channel_key, &st.stream_key);
        }
    }

    fn handle_stream_failure(&mut self, reason: String, cx: &mut Context<Self>) {
        self.watchdog = None;
        if let Some(next_idx) =
            next_failover_index(&self.streams, &self.tried_streams, self.active_stream_idx)
        {
            let total = self.streams.len();
            let notice = tf!("Switching to backup source {0}/{1}…", next_idx + 1, total);
            self.failover_notice = Some(notice);
            self.start_channel_stream(next_idx, false, cx);
            return;
        }
        self.loading = false;
        self.buffering = false;
        self.failover_notice = None;
        self.error = Some(reason);
        self.refresh_idle_guard(cx);
        cx.notify();
    }

    fn handle_event(&mut self, ev: MpvEvent, cx: &mut Context<Self>) {
        match ev {
            MpvEvent::FileLoaded => {
                self.loading = false;
                self.watchdog = None;
                self.error = None;
                self.eof = false;
                self.failover_notice = None;
                self.persist_last_play_success();
                self.refresh_tracks();
                self.refresh_idle_guard(cx);
                cx.notify();
            }
            MpvEvent::PlaybackRestart => {
                if let Some(ms) = crate::perf::finish_channel_switch_ms()
                    && crate::perf::on()
                {
                    eprintln!("[perf] channel switch {ms:.1} ms");
                }
                self.loading = false;
                self.buffering = false;
                self.watchdog = None;
                self.failover_notice = None;
                self.refresh_tracks();
                self.refresh_idle_guard(cx);
                cx.notify();
            }
            MpvEvent::EndFile {
                eof,
                stopped,
                error,
            } => {
                if stopped && self.loading {
                    // Previous stream stopped because `loadfile ... replace` started a new one;
                    // keep `loading` and `watchdog` armed for the incoming stream.
                    return;
                }
                self.buffering = false;
                if let Some(err) = error {
                    self.handle_stream_failure(err, cx);
                    return;
                }
                self.loading = false;
                self.watchdog = None;
                self.eof = eof;
                self.refresh_idle_guard(cx);
                cx.notify();
            }
            MpvEvent::Prop(name, val) => {
                let mut immediate = true;
                match (name, val) {
                    ("time-pos", PropValue::Double(t)) => {
                        self.time = t;
                        immediate = false;
                    }
                    ("duration", PropValue::Double(d)) => {
                        self.duration = d;
                    }
                    ("pause", PropValue::Flag(p)) => {
                        self.paused = p;
                        self.refresh_idle_guard(cx);
                    }
                    ("eof-reached", PropValue::Flag(e)) => {
                        self.eof = e;
                        self.refresh_idle_guard(cx);
                    }
                    ("paused-for-cache", PropValue::Flag(b)) => {
                        self.buffering = b;
                    }
                    ("volume", PropValue::Double(v)) => {
                        self.volume = v;
                    }
                    ("mute", PropValue::Flag(m)) => {
                        self.muted = m;
                    }
                    ("dwidth", PropValue::Double(w)) => {
                        self.video_size.0 = w;
                    }
                    ("dheight", PropValue::Double(h)) => {
                        self.video_size.1 = h;
                    }
                    ("container-fps", PropValue::Double(fps)) => {
                        self.fps = fps;
                        immediate = false;
                    }
                    _ => {
                        immediate = false;
                    }
                }
                if immediate || self.last_prop_notify.elapsed() >= Duration::from_millis(250) {
                    self.last_prop_notify = Instant::now();
                    cx.notify();
                }
            }
            MpvEvent::Frame => {
                let Some(mpv) = &self.mpv else { return };
                let Some(vf) = mpv.take_frame() else { return };
                let t0 = Instant::now();
                if let Some(bars) = vf.detected_bars {
                    self.auto_crop.feed(bars);
                }
                let auto_trim = self.auto_crop.trim;
                if let Some(buf) = image::RgbaImage::from_raw(vf.width, vf.height, vf.data) {
                    let img = Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(
                        buf
                    )]));
                    self.video_frame.update(cx, |vf_state, cx| {
                        vf_state.auto_trim = auto_trim;
                        if let Some(drop_img) = vf_state.replace_frame(img) {
                            cx.drop_image(drop_img, None);
                        }
                        cx.notify();
                    });
                    crate::perf::add(&crate::perf::UI_FRAMES, 1);
                    crate::perf::add(&crate::perf::UI_HANDLE_US, t0.elapsed().as_micros() as u64);
                }
            }
            MpvEvent::Shutdown => {}
        }
    }

    /// Low-level `libmpv` loader with clean per-stream header/demuxer/proxy reset & watchdog.
    pub fn play_target(&mut self, target: StreamTarget, cx: &mut Context<Self>) {
        if self.recording_path.is_some() {
            self.stop_recording(cx);
        }
        crate::perf::record_channel_switch_start();
        let Some(mpv) = self.ensure_mpv(cx) else {
            return;
        };
        mpv.reset_presented_frames();
        self.apply_adaptive_cache(false);
        self.load_serial = self.load_serial.wrapping_add(1);
        let serial = self.load_serial;

        self.current = Some(target.clone());
        self.tracks.clear();
        self.loading = true;
        self.buffering = false;
        self.error = None;
        self.eof = false;
        self.time = 0.0;
        self.duration = 0.0;
        self.auto_crop = super::aspect::AutoCrop::default();
        mpv.set("video-crop", "");
        self.sync_aspect_mode(cx);

        // Reset per-stream headers & demuxer options cleanly before every channel switch.
        // Re-sanitize all header values & names at the sink to prevent CRLF / option injection.
        let ua = target
            .headers
            .user_agent
            .as_deref()
            .and_then(crate::iptv::m3u::sanitize_header_value)
            .unwrap_or_else(|| crate::http::BROWSER_UA.to_string());
        mpv.set("user-agent", &ua);
        let referrer = target
            .headers
            .referrer
            .as_deref()
            .and_then(crate::iptv::m3u::sanitize_header_value)
            .unwrap_or_default();
        mpv.set("referrer", &referrer);

        let mut fields: Vec<String> = Vec::new();
        if let Some(origin) = target
            .headers
            .origin
            .as_deref()
            .and_then(crate::iptv::m3u::sanitize_header_value)
        {
            fields.push(format!("Origin: {origin}"));
        }
        if let Some(cookie) = target
            .headers
            .cookie
            .as_deref()
            .and_then(crate::iptv::m3u::sanitize_header_value)
        {
            fields.push(format!("Cookie: {cookie}"));
        }
        for (k, v) in &target.headers.extra {
            if crate::iptv::m3u::is_valid_header_name(k)
                && let Some(clean_v) = crate::iptv::m3u::sanitize_header_value(v)
            {
                fields.push(format!("{}: {clean_v}", k.trim()));
            }
        }
        // Use MPV_FORMAT_NODE_ARRAY so header values containing commas cannot inject extra headers.
        mpv.set_string_list("http-header-fields", &fields);

        if let Some(key) = target
            .decryption_key
            .as_deref()
            .map(str::trim)
            .filter(|k| crate::iptv::m3u::is_valid_decryption_key(k))
        {
            mpv.set("demuxer-lavf-o", &format!("decryption_key={key}"));
        } else {
            mpv.set("demuxer-lavf-o", "");
        }

        let s = store::settings_snapshot();
        let readahead = target
            .network_caching_ms
            .map(|ms| (ms as f64 / 1000.0).clamp(1.0, 30.0))
            .unwrap_or(if target.is_acestream { 10.0 } else { 4.0 });
        mpv.set_f64("demuxer-readahead-secs", readahead);

        let timeout_secs = if target.is_acestream {
            s.stream_timeout_secs.max(25)
        } else {
            s.stream_timeout_secs
        };
        mpv.set("network-timeout", &timeout_secs.to_string());

        let reconnect_opts = if s.auto_reconnect {
            "reconnect=1,reconnect_streamed=1,reconnect_delay_max=5"
        } else {
            ""
        };
        mpv.set("stream-lavf-o", reconnect_opts);

        // Validate stream URL at the sink before resolving multicast/proxy or passing to `loadfile`.
        let validated_url = match crate::iptv::m3u::validate_stream_url(&target.url) {
            Ok(u) => u,
            Err(e) => {
                self.handle_stream_failure(e.to_string(), cx);
                return;
            }
        };

        // Resolve multicast (with optional UDPxy) or SOCKS5 local HTTP proxy bridge.
        let udpxy = (!s.udpxy_url.trim().is_empty()).then_some(s.udpxy_url.as_str());
        let mut play_url = resolve_multicast_url(&validated_url, udpxy);

        if let Some(proxy_str) = store::proxy_setting() {
            let is_http_stream = url::Url::parse(&play_url)
                .ok()
                .is_some_and(|u| matches!(u.scheme(), "http" | "https"));
            if !target.is_acestream && is_http_stream {
                if proxy::needs_socks_bridge(&proxy_str) {
                    mpv.set("http-proxy", "");
                    if let Some(bridged) = proxy::local_url(&play_url, &target.headers) {
                        play_url = bridged;
                    } else {
                        // Fail-closed: never leak real IP when a SOCKS proxy is explicitly configured.
                        self.handle_stream_failure("SOCKS proxy bridge unavailable".into(), cx);
                        return;
                    }
                } else if store::mpv_http_proxy(&proxy_str) {
                    mpv.set("http-proxy", &proxy_str);
                } else {
                    self.handle_stream_failure("Invalid proxy configuration".into(), cx);
                    return;
                }
            } else {
                mpv.set("http-proxy", "");
            }
        } else {
            mpv.set("http-proxy", "");
        }

        if self.video_suspended {
            self.saved_vid_before_suspend = Some("auto".to_string());
            mpv.set("vid", "no");
        } else {
            mpv.set("vid", "auto");
        }
        mpv.set("aid", "auto");
        mpv.set_flag("pause", false);

        self.arm_watchdog(serial, timeout_secs, cx);

        if let Err(e) = mpv.command(&["loadfile", &play_url, "replace"]) {
            self.handle_stream_failure(e.to_string(), cx);
            return;
        }
        self.refresh_idle_guard(cx);
        cx.notify();
    }

    /// Plays an external/ad-hoc stream target (e.g., promoted from Preview window),
    /// cleanly clearing any prior channel / AceStream failover state first.
    pub fn play_external_target(&mut self, target: StreamTarget, cx: &mut Context<Self>) {
        self.stop_active_ace();
        self.active_channel = None;
        self.streams.clear();
        self.active_stream_idx = 0;
        self.tried_streams.clear();
        self.failover_notice = None;
        self.play_target(target, cx);
    }

    /// Plays a direct IPTV URL (not backed by a SQLite channel record).
    pub fn play_url(&mut self, url: String, title: Option<String>, cx: &mut Context<Self>) {
        self.stop_active_ace();
        self.active_channel = None;
        self.streams.clear();
        self.active_stream_idx = 0;
        self.tried_streams.clear();
        self.failover_notice = None;

        let trimmed = match crate::iptv::m3u::validate_stream_url(&url) {
            Ok(u) => u,
            Err(e) => {
                let msg = e.to_string();
                self.error = Some(msg.clone());
                toast(cx, msg);
                cx.notify();
                return;
            }
        };
        let label = title.unwrap_or_else(|| {
            url::Url::parse(&trimmed)
                .ok()
                .and_then(|parsed| {
                    parsed
                        .path_segments()
                        .and_then(|mut segs| segs.next_back())
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .or_else(|| parsed.host_str().map(str::to_string))
                })
                .unwrap_or_else(|| "IPTV Stream".to_string())
        });
        self.play_target(
            StreamTarget {
                id: trimmed.clone(),
                title: label,
                group: "Direct URL".into(),
                url: trimmed,
                logo: None,
                headers: StreamHeaders::default(),
                decryption_key: None,
                network_caching_ms: None,
                is_acestream: false,
            },
            cx,
        );
    }

    /// Opens an IPTV channel from SQLite, starting from `stream_idx` or its saved `LastPlay` source,
    /// with automatic failover across backup mirror streams on timeout or error.
    pub fn play_channel(
        &mut self,
        ch: ChannelRecord,
        stream_idx: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        let streams = iptv_store::playable_channel_streams(ch.id);
        if streams.is_empty() {
            toast(cx, translate("No streams available for this channel"));
            return;
        }
        let start_idx = stream_idx
            .filter(|&i| i < streams.len())
            .unwrap_or_else(|| preferred_stream_index(&streams, ch.last_stream_key.as_deref()));

        self.active_channel = Some(ch);
        self.streams = streams;
        self.tried_streams.clear();
        self.failover_notice = None;
        self.start_channel_stream(start_idx, true, cx);
    }

    /// Switches manually to mirror index `idx` of the active channel.
    pub fn switch_stream(&mut self, idx: usize, cx: &mut Context<Self>) {
        if idx >= self.streams.len() {
            return;
        }
        self.tried_streams.clear();
        self.failover_notice = None;
        self.start_channel_stream(idx, true, cx);
    }

    /// Cycles to the next mirror source of the active channel (`N` shortcut).
    pub fn next_stream(&mut self, cx: &mut Context<Self>) {
        if self.streams.len() <= 1 {
            return;
        }
        let next = (self.active_stream_idx + 1) % self.streams.len();
        self.switch_stream(next, cx);
        toast(
            cx,
            tf!("Source {0}/{1}", next + 1, self.streams.len()),
        );
    }

    fn start_channel_stream(
        &mut self,
        idx: usize,
        reset_tried: bool,
        cx: &mut Context<Self>,
    ) {
        self.stop_active_ace();
        if reset_tried {
            self.tried_streams.clear();
        }
        if !self.tried_streams.contains(&idx) {
            self.tried_streams.push(idx);
        }
        self.active_stream_idx = idx;

        let Some(ch) = self.active_channel.clone() else {
            return;
        };
        let Some(st) = self.streams.get(idx).cloned() else {
            return;
        };

        if st
            .options
            .drm_scheme
            .is_some_and(DrmScheme::is_unsupported_hardware_drm)
        {
            self.handle_stream_failure(
                translate("This channel uses DRM (Widevine/PlayReady) which is not supported")
                    .to_string(),
                cx,
            );
            return;
        }

        if st.kind == StreamKind::AceStream {
            self.load_serial = self.load_serial.wrapping_add(1);
            let serial = self.load_serial;
            self.current = Some(StreamTarget {
                id: ch.channel_key.clone(),
                title: ch.name.clone(),
                group: ch.group_name.clone(),
                url: st.url.clone(),
                logo: ch.logo.clone(),
                headers: st.options.headers.clone(),
                decryption_key: None,
                network_caching_ms: st.options.network_caching_ms,
                is_acestream: true,
            });
            self.loading = true;
            self.error = None;
            self.failover_notice = Some(translate("Starting AceStream Engine…").to_string());
            cx.notify();

            let content_id = st.url.clone();
            self.ace_task = Some(cx.spawn(async move |this, cx| {
                let res = blocking(move || acestream::prepare_session(&content_id)).await;
                let _ = this.update(cx, |p, cx| {
                    if p.load_serial != serial {
                        if let Ok(sess) = res {
                            acestream::stop_session_async(sess);
                        }
                        return;
                    }
                    match res {
                        Ok(session) => {
                            let url = session.stream_url.clone();
                            p.active_ace = Some(session);
                            p.failover_notice = None;
                            p.play_target(
                                StreamTarget {
                                    id: ch.channel_key,
                                    title: ch.name,
                                    group: ch.group_name,
                                    url,
                                    logo: ch.logo,
                                    headers: StreamHeaders::default(),
                                    decryption_key: None,
                                    network_caching_ms: st.options.network_caching_ms,
                                    is_acestream: true,
                                },
                                cx,
                            );
                        }
                        Err(e) => {
                            p.handle_stream_failure(e.to_string(), cx);
                        }
                    }
                });
            }));
            return;
        }

        self.play_target(
            StreamTarget {
                id: ch.channel_key,
                title: ch.name,
                group: ch.group_name,
                url: st.url,
                logo: ch.logo,
                headers: st.options.headers,
                decryption_key: st.options.decryption_key,
                network_caching_ms: st.options.network_caching_ms,
                is_acestream: false,
            },
            cx,
        );
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        if self.active_channel.is_some() && !self.streams.is_empty() {
            let idx = self.active_stream_idx.min(self.streams.len() - 1);
            self.start_channel_stream(idx, true, cx);
        } else if let Some(target) = self.current.clone() {
            self.play_target(target, cx);
        }
    }

    pub fn stop(&mut self, cx: &mut Context<Self>) {
        if self.recording_path.is_some() {
            self.stop_recording(cx);
        }
        self.load_serial = self.load_serial.wrapping_add(1);
        self.watchdog = None;
        self.cropdetect_task = None;
        self.saved_vid_before_suspend = None;
        self.stop_active_ace();
        if let Some(mpv) = &self.mpv {
            mpv.reset_presented_frames();
            if self.cropdetect_active {
                mpv.set("vf", "");
                mpv.set("video-crop", "");
            }
            let _ = mpv.command(&["stop"]);
        }
        self.cropdetect_active = false;
        self.auto_crop = super::aspect::AutoCrop::default();
        self.current = None;
        self.active_channel = None;
        self.streams.clear();
        self.tracks.clear();
        self.failover_notice = None;
        self.loading = false;
        self.buffering = false;
        self.paused = false;
        self.eof = false;
        self.error = None;
        self.video_frame.update(cx, |vf, cx| {
            vf.auto_trim = (0.0, 0.0);
            if let Some(prev) = vf.frame.take() {
                cx.drop_image(prev, None);
            }
            if let Some(prev) = vf.old_frame.take() {
                cx.drop_image(prev, None);
            }
            cx.notify();
        });
        self.refresh_idle_guard(cx);
        cx.notify();
    }

    pub fn set_paused(&mut self, paused: bool, cx: &mut Context<Self>) {
        self.paused = paused;
        if paused {
            self.apply_adaptive_cache(true);
        }
        if let Some(mpv) = &self.mpv {
            mpv.set_flag("pause", paused);
        }
        self.refresh_idle_guard(cx);
        cx.notify();
    }

    pub fn toggle_pause(&mut self, cx: &mut Context<Self>) {
        if self.eof {
            self.reload(cx);
            return;
        }
        self.set_paused(!self.paused, cx);
    }

    pub fn toggle_pause_with_feedback(&mut self, cx: &mut Context<Self>) {
        self.toggle_pause(cx);
        let fb = if self.paused {
            KeyboardFeedback::Pause
        } else {
            KeyboardFeedback::Play
        };
        self.show_keyboard_feedback(fb, cx);
    }

    pub fn set_volume(&mut self, vol: f64) {
        if !vol.is_finite() {
            return;
        }
        let clamped = vol.clamp(0.0, 150.0);
        self.volume = clamped;
        if clamped > 0.0 && self.muted {
            self.muted = false;
            if let Some(mpv) = &self.mpv {
                mpv.set_flag("mute", false);
            }
        }
        if let Some(mpv) = &self.mpv {
            mpv.set_f64("volume", clamped);
        }
        if !self.standalone {
            schedule_volume_save(clamped);
        }
    }

    pub fn toggle_mute_with_feedback(&mut self, cx: &mut Context<Self>) {
        self.muted = !self.muted;
        if let Some(mpv) = &self.mpv {
            mpv.set_flag("mute", self.muted);
        }
        self.show_keyboard_feedback(KeyboardFeedback::Mute(self.muted), cx);
    }

    pub fn apply_settings(&mut self) {
        let s = store::settings_snapshot();
        if let Some(mpv) = &self.mpv {
            mpv.set(
                "hwdec",
                surface::hwdec_option(self.render_backend, s.hwdec),
            );
            mpv.set("deinterlace", if s.deinterlace { "yes" } else { "no" });
            mpv.set("af", eq_filter(&s.eq_preset));
            mpv.redraw();
        }
    }

    pub fn cycle_rotation(&mut self) {
        self.rotation = (self.rotation + 90) % 360;
        if let Some(mpv) = &self.mpv {
            mpv.set("video-rotate", &self.rotation.to_string());
            mpv.redraw();
        }
    }

    fn schedule_track_refresh(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(150))
                .await;
            let _ = this.update(cx, |pl, cx| {
                pl.refresh_tracks();
                cx.notify();
            });
        })
        .detach();
    }

    /// Cycles through HLS video variants (`vid`: Auto → variant 1 → variant 2 …).
    pub fn cycle_video_quality(&mut self, cx: &mut Context<Self>) {
        if self.tracks.is_empty() {
            self.refresh_tracks();
        }
        let vids: Vec<TrackInfo> = self.video_tracks().into_iter().cloned().collect();
        if vids.len() <= 1 {
            toast(cx, translate("Single video quality"));
            return;
        }
        let cur_idx = vids.iter().position(|t| t.selected);
        let next = match cur_idx {
            Some(i) if i + 1 < vids.len() => Some(&vids[i + 1]),
            _ => Some(&vids[0]),
        };
        if let Some(t) = next
            && let Some(mpv) = &self.mpv
        {
            let target_id = t.id;
            let label = t.display_label();
            if self.video_suspended {
                self.saved_vid_before_suspend = Some(target_id.to_string());
            } else {
                mpv.set("vid", &target_id.to_string());
            }
            for tr in &mut self.tracks {
                if tr.kind == TrackKind::Video {
                    tr.selected = tr.id == target_id;
                }
            }
            toast(cx, tf!("Quality: {0}", label));
            self.schedule_track_refresh(cx);
            cx.notify();
        }
    }

    pub fn cycle_audio_track(&mut self, cx: &mut Context<Self>) {
        if self.tracks.is_empty() {
            self.refresh_tracks();
        }
        let auds: Vec<TrackInfo> = self.audio_tracks().into_iter().cloned().collect();
        if auds.is_empty() {
            toast(cx, translate("No audio tracks"));
            return;
        }
        let cur_idx = auds.iter().position(|t| t.selected).unwrap_or(0);
        let next = &auds[(cur_idx + 1) % auds.len()];
        if let Some(mpv) = &self.mpv {
            let target_id = next.id;
            let label = next.display_label();
            mpv.set("aid", &target_id.to_string());
            for tr in &mut self.tracks {
                if tr.kind == TrackKind::Audio {
                    tr.selected = tr.id == target_id;
                }
            }
            toast(cx, tf!("Audio: {0}", label));
            self.schedule_track_refresh(cx);
            cx.notify();
        }
    }

    pub fn cycle_subtitles(&mut self, cx: &mut Context<Self>) {
        if self.tracks.is_empty() {
            self.refresh_tracks();
        }
        let subs: Vec<TrackInfo> = self.sub_tracks().into_iter().cloned().collect();
        if subs.is_empty() {
            toast(cx, translate("No subtitles available"));
            return;
        }
        let cur_idx = subs.iter().position(|t| t.selected);
        let Some(mpv) = &self.mpv else { return };
        let selected_id: Option<i64> = match cur_idx {
            None => {
                mpv.set("sid", &subs[0].id.to_string());
                toast(cx, tf!("Subtitles: {0}", subs[0].display_label()));
                Some(subs[0].id)
            }
            Some(i) if i + 1 < subs.len() => {
                mpv.set("sid", &subs[i + 1].id.to_string());
                toast(cx, tf!("Subtitles: {0}", subs[i + 1].display_label()));
                Some(subs[i + 1].id)
            }
            Some(_) => {
                mpv.set("sid", "no");
                toast(cx, translate("Subtitles: Off"));
                None
            }
        };
        for tr in &mut self.tracks {
            if tr.kind == TrackKind::Sub {
                tr.selected = Some(tr.id) == selected_id;
            }
        }
        self.schedule_track_refresh(cx);
        cx.notify();
    }

    pub fn screenshot(&mut self, cx: &mut Context<Self>) {
        let Some(mpv) = self.mpv.clone() else { return };
        let dir = dirs::picture_dir()
            .unwrap_or_else(store::data_dir)
            .join("StreamTV");
        let _ = std::fs::create_dir_all(&dir);
        let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S-%3f");
        let path = dir.join(format!("streamtv-{stamp}.png"));
        let path_str = path.to_string_lossy().into_owned();
        cx.spawn(async move |_, cx| {
            let p_run = path_str.clone();
            let res = blocking(move || mpv.command_sync(&["screenshot-to-file", &p_run, "video"]))
                .await;
            cx.update(|cx| match res {
                Ok(()) => toast(cx, tf!("Screenshot saved to {0}", path_str)),
                Err(e) => toast(cx, tf!("Screenshot failed: {0}", e)),
            });
        })
        .detach();
    }

    /// Toggles lossless stream recording (`libmpv` `stream-record`) for the active IPTV stream.
    pub fn toggle_recording(&mut self, cx: &mut Context<Self>) {
        if self.recording_path.is_some() {
            self.stop_recording(cx);
            return;
        }
        let Some(cur) = self.current.clone() else {
            toast(cx, translate("No active stream to record"));
            return;
        };
        if self.video_suspended {
            self.set_video_suspended(false, cx);
        }
        let Some(mpv) = &self.mpv else { return };
        let s = store::settings_snapshot();
        let dir = crate::iptv::record::recordings_dir();
        let out_path = crate::iptv::record::build_recording_path(
            &dir,
            &s.recording_template,
            &cur.title,
            None,
            &s.recording_format,
        );
        let path_str = out_path.to_string_lossy().into_owned();
        mpv.set("stream-record", &path_str);
        self.recording_path = Some(path_str.clone());
        self.recording_started_at = Some(Instant::now());
        toast(cx, tf!("Recording started: {0}", path_str));
        cx.notify();
    }

    pub fn stop_recording(&mut self, cx: &mut Context<Self>) {
        if let Some(mpv) = &self.mpv {
            mpv.set("stream-record", "");
        }
        self.recording_started_at = None;
        if let Some(path) = self.recording_path.take() {
            toast(cx, tf!("Recording saved to {0}", path));
        }
        cx.notify();
    }

    /// Seeks backward/forward within the live Timeshift buffer (or VOD/Catch-up stream).
    pub fn seek_relative(&mut self, secs: f64, cx: &mut Context<Self>) {
        if self.mpv.is_none() {
            return;
        }
        self.apply_adaptive_cache(true);
        let Some(mpv) = &self.mpv else { return };
        let delta = format!("{secs:.0}");
        if mpv.command(&["seek", &delta, "relative"]).is_ok() {
            let label = if secs < 0.0 {
                tf!("Timeshift {0}s", secs as i64)
            } else {
                tf!("Timeshift +{0}s", secs as i64)
            };
            toast(cx, label);
            cx.notify();
        }
    }

    /// Jumps back to the live edge of the current stream.
    pub fn jump_to_live(&mut self, cx: &mut Context<Self>) {
        if self.paused {
            self.set_paused(false, cx);
        }
        if let Some(mpv) = &self.mpv {
            let _ = mpv.command(&["seek", "100", "absolute-percent"]);
            toast(cx, translate("Jumped to live edge"));
        }
    }

    /// Plays a Catch-up archive URL for a past EPG programme on `ch`.
    pub fn play_catchup(
        &mut self,
        ch: ChannelRecord,
        prog_title: &str,
        catchup_url: String,
        cx: &mut Context<Self>,
    ) {
        self.stop_active_ace();
        let streams = iptv_store::playable_channel_streams(ch.id);
        let idx = preferred_stream_index(&streams, ch.last_stream_key.as_deref());
        let headers = streams
            .get(idx)
            .map(|s| s.options.headers.clone())
            .unwrap_or_default();
        self.active_channel = Some(ch.clone());
        self.streams = streams;
        self.tried_streams.clear();
        self.failover_notice = None;
        self.play_target(
            StreamTarget {
                id: format!("catchup:{}", ch.channel_key),
                title: format!("{} · {}", ch.name, prog_title),
                group: translate("Catch-up").to_string(),
                url: catchup_url,
                logo: ch.logo,
                headers,
                decryption_key: None,
                network_caching_ms: Some(5000),
                is_acestream: false,
            },
            cx,
        );
    }

    pub fn is_in_pip(&self) -> bool {
        self.in_pip
    }

    pub fn is_video_suspended(&self) -> bool {
        self.video_suspended
    }

    pub fn set_in_pip(&mut self, in_pip: bool, cx: &mut Context<Self>) {
        self.in_pip = in_pip;
        if in_pip && self.video_suspended {
            self.set_video_suspended(false, cx);
        }
        self.refresh_idle_guard(cx);
        cx.notify();
    }

    /// Suspends (`vid=no`) or resumes (`vid=<prev>`) video decoding when the main window
    /// is hidden/minimized, hiding or showing the native GPU child surface accordingly.
    pub fn set_video_suspended(&mut self, suspended: bool, cx: &mut Context<Self>) {
        if self.video_suspended == suspended {
            return;
        }
        if suspended {
            let prev_vid = self
                .mpv
                .as_ref()
                .and_then(|mpv| mpv.get_string("vid"))
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty() && v != "no")
                .or_else(|| {
                    self.video_tracks()
                        .into_iter()
                        .find(|t| t.selected)
                        .map(|t| t.id.to_string())
                })
                .unwrap_or_else(|| "auto".to_string());
            self.saved_vid_before_suspend = Some(prev_vid);
            self.video_suspended = true;
            if let Some(mpv) = &self.mpv {
                mpv.set("vid", "no");
            }
            if let Some(surf) = self.native_surface.borrow_mut().as_mut() {
                surf.set_visible(false);
            }
        } else {
            let prev_vid = self
                .saved_vid_before_suspend
                .take()
                .unwrap_or_else(|| "auto".to_string());
            self.video_suspended = false;
            if let Some(mpv) = &self.mpv {
                mpv.set("vid", &prev_vid);
                mpv.redraw();
            }
            if self.render_backend == RenderBackend::NativeGpu
                && self.current.is_some()
                && self.error.is_none()
                && !self.in_pip
                && let Some(surf) = self.native_surface.borrow_mut().as_mut()
            {
                surf.set_visible(true);
            }
        }
        cx.notify();
    }

    /// Synchronizes `libmpv` `cropdetect` video filter & 1 Hz metadata polling when
    /// `aspect_mode == "auto"` in `RenderBackend::NativeGpu` mode, and clears `vf`
    /// when leaving `"auto"` mode.
    pub fn sync_aspect_mode(&mut self, cx: &mut Context<Self>) {
        let auto_mode = store::settings_snapshot().aspect_mode == "auto";
        let wants_native_cropdetect =
            auto_mode && self.render_backend == RenderBackend::NativeGpu && self.mpv.is_some();

        if !wants_native_cropdetect {
            self.cropdetect_task = None;
            if self.cropdetect_active {
                self.cropdetect_active = false;
                if let Some(mpv) = &self.mpv {
                    mpv.set("vf", "");
                    mpv.set("video-crop", "");
                }
            }
            if !auto_mode {
                self.auto_crop = super::aspect::AutoCrop::default();
                self.video_frame.update(cx, |vf, cx| {
                    if vf.auto_trim != (0.0, 0.0) {
                        vf.auto_trim = (0.0, 0.0);
                        cx.notify();
                    }
                });
            }
            return;
        }

        if !self.cropdetect_active {
            if let Some(mpv) = &self.mpv {
                mpv.set("vf", CROPDETECT_VF);
            }
            self.cropdetect_active = true;
        }

        if self.cropdetect_task.is_none() {
            self.cropdetect_task = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_secs(1))
                        .await;
                    let keep = this
                        .update(cx, |pl, cx| pl.poll_native_cropdetect(cx))
                        .unwrap_or(false);
                    if !keep {
                        break;
                    }
                }
            }));
        }
    }

    fn poll_native_cropdetect(&mut self, cx: &mut Context<Self>) -> bool {
        if self.render_backend != RenderBackend::NativeGpu
            || store::settings_snapshot().aspect_mode != "auto"
        {
            self.sync_aspect_mode(cx);
            return false;
        }
        let Some(mpv) = &self.mpv else {
            self.cropdetect_active = false;
            self.cropdetect_task = None;
            return false;
        };
        if self.current.is_none() || self.paused || self.video_suspended {
            return true;
        }
        let (vw, vh) = self.video_size;
        if vw <= 0.0 || vh <= 0.0 {
            return true;
        }
        if let Some(raw) = mpv.get_string("vf-metadata/cropdetect") {
            let detected = super::aspect::parse_cropdetect_metadata(&raw, vw as f32, vh as f32);
            if self.auto_crop.feed(detected) {
                let trim = self.auto_crop.trim;
                let crop_prop = super::aspect::mpv_video_crop(trim, vw, vh).unwrap_or_default();
                mpv.set("video-crop", &crop_prop);
                self.video_frame.update(cx, |vf, cx| {
                    vf.auto_trim = trim;
                    cx.notify();
                });
            }
        }
        true
    }

    pub fn refresh_idle_guard(&self, cx: &mut App) {
        if self.standalone {
            return;
        }
        let active = self.current.is_some() && !self.paused && !self.eof && self.error.is_none();
        if self.in_pip {
            crate::idle_inhibit::set_playing(cx, Some(false), Some(active));
        } else {
            crate::idle_inhibit::set_playing(cx, Some(active), None);
        }
    }
}

/// Coalesces rapid volume wheel/keyboard adjustments into a single disk write after 400 ms idle.
fn schedule_volume_save(vol: f64) {
    use parking_lot::{Condvar, Mutex};
    use std::sync::OnceLock;

    struct VolSaver {
        pending: Mutex<Option<(f64, Instant)>>,
        cv: Condvar,
    }

    static SAVER: OnceLock<VolSaver> = OnceLock::new();
    let saver = SAVER.get_or_init(|| {
        let s = VolSaver {
            pending: Mutex::new(None),
            cv: Condvar::new(),
        };
        let _ = std::thread::Builder::new()
            .name("streamtv-vol-save".into())
            .spawn(|| {
                let Some(saver) = SAVER.get() else { return };
                loop {
                    let target = {
                        let mut guard = saver.pending.lock();
                        while guard.is_none() {
                            saver.cv.wait(&mut guard);
                        }
                        loop {
                            let Some((v, deadline)) = *guard else {
                                break None;
                            };
                            let now = Instant::now();
                            if now >= deadline {
                                *guard = None;
                                break Some(v);
                            }
                            saver.cv.wait_until(&mut guard, deadline);
                        }
                    };
                    if let Some(v) = target {
                        store::update_settings(|s| s.volume = v);
                    }
                }
            });
        s
    });

    let mut guard = saver.pending.lock();
    *guard = Some((vol, Instant::now() + Duration::from_millis(400)));
    saver.cv.notify_one();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::iptv::m3u::StreamOptions;

    #[::core::prelude::v1::test]
    fn parses_mpv_track_list_json_variants_audio_and_subtitles() {
        let json = r#"[
            {"id":1,"type":"video","codec":"h264","demux-w":1920,"demux-h":1080,"selected":true},
            {"id":2,"type":"video","codec":"h264","demux-w":1280,"demux-h":720,"selected":false},
            {"id":1,"type":"audio","lang":"vie","title":"Thuyết minh","codec":"aac","selected":true},
            {"id":2,"type":"audio","lang":"eng","codec":"aac","selected":false},
            {"id":1,"type":"sub","lang":"vie","title":"Tiếng Việt","selected":false}
        ]"#;
        let tracks = parse_track_list(json);
        assert_eq!(tracks.len(), 5);
        assert_eq!(tracks[0].display_label(), "1080p (h264)");
        assert_eq!(tracks[1].display_label(), "720p (h264)");
        assert_eq!(tracks[2].display_label(), "Thuyết minh · vie");
        assert_eq!(tracks[3].display_label(), "eng");
        assert_eq!(tracks[4].display_label(), "Tiếng Việt · vie");
    }

    #[::core::prelude::v1::test]
    fn selects_next_failover_candidate_skipping_tried_and_drm() {
        let make = |id: i64, drm: Option<DrmScheme>| ChannelStreamRecord {
            id,
            channel_id: 1,
            source_id: id,
            source_name: format!("S{id}"),
            stream_key: format!("k{id}"),
            url: format!("https://s{id}.example/live.m3u8"),
            kind: StreamKind::Http,
            options: StreamOptions {
                drm_scheme: drm,
                ..Default::default()
            },
            health_status: None,
            health_latency_ms: 0,
        };
        let streams = vec![
            make(1, None),
            make(2, Some(DrmScheme::Widevine)),
            make(3, None),
            make(4, Some(DrmScheme::ClearKey)),
        ];
        // From index 0, index 1 is Widevine (skipped), so index 2 is chosen.
        assert_eq!(next_failover_index(&streams, &[0], 0), Some(2));
        // ClearKey is playable, so after 0 and 2 fail, index 3 is chosen.
        assert_eq!(next_failover_index(&streams, &[0, 2], 2), Some(3));
        // Once all playable mirrors are tried, returns None.
        assert_eq!(next_failover_index(&streams, &[0, 2, 3], 3), None);
    }

    #[::core::prelude::v1::test]
    fn adaptive_cache_uses_small_ram_budget_for_live_and_disk_spill_for_timeshift() {
        let live = build_cache_options(false, 128, std::path::Path::new("/tmp/st-cache"));
        assert_eq!(live.max_bytes, "12MiB");
        assert_eq!(live.max_back_bytes, "4MiB");
        assert_eq!(live.cache_secs, "30");
        assert_eq!(live.cache_on_disk, "no");

        let ts = build_cache_options(true, 128, std::path::Path::new("/tmp/st-cache"));
        assert_eq!(ts.max_bytes, "24MiB");
        assert_eq!(ts.max_back_bytes, "128MiB");
        assert_eq!(ts.cache_secs, "1800");
        assert_eq!(ts.cache_on_disk, "yes");
        assert_eq!(ts.cache_dir, "/tmp/st-cache");

        let clamped_lo = build_cache_options(true, 4, std::path::Path::new("/tmp/st-cache"));
        assert_eq!(clamped_lo.max_back_bytes, "16MiB");
        let clamped_hi = build_cache_options(true, 2048, std::path::Path::new("/tmp/st-cache"));
        assert_eq!(clamped_hi.max_back_bytes, "512MiB");
    }

    #[::core::prelude::v1::test]
    fn video_frame_state_retains_at_most_one_previous_frame() {
        let make = || {
            Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(
                image::RgbaImage::new(2, 2)
            )]))
        };
        let mut state = VideoFrameState::default();
        let f1 = make();
        let f2 = make();
        let f3 = make();
        assert!(state.replace_frame(f1.clone()).is_none());
        assert!(state.replace_frame(f2.clone()).is_none());
        let evicted = state.replace_frame(f3.clone()).expect("first frame evicted");
        assert!(Arc::ptr_eq(&evicted, &f1));
        assert!(Arc::ptr_eq(state.old_frame.as_ref().unwrap(), &f2));
        assert!(Arc::ptr_eq(state.frame.as_ref().unwrap(), &f3));
    }

    #[::core::prelude::v1::test]
    fn test_hidden_window_suspends_and_resumes_video() {
        assert!(should_suspend_video(true, false, false)); // minimized, no PiP, not recording -> suspend
        assert!(!should_suspend_video(true, true, false)); // minimized, PiP active -> keep running
        assert!(!should_suspend_video(true, false, true)); // minimized, recording active -> keep running
        assert!(!should_suspend_video(false, false, false)); // visible -> keep running
    }
}
