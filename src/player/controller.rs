//! IPTV player controller: owns the `libmpv` instance, stream metadata, playback state, and frame delivery.
use super::mpv::{Mpv, MpvEvent, PropValue};
use crate::i18n::{t as translate, tf};
use crate::store;
use crate::ui::toast;
use gpui_kit::*;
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

#[allow(dead_code)]
pub fn eq_label(id: &str) -> &'static str {
    EQ_PRESETS
        .iter()
        .find(|&&(k, _, _)| k == id)
        .map(|&(_, l, _)| l)
        .unwrap_or("Off")
}

fn eq_filter(id: &str) -> &'static str {
    EQ_PRESETS
        .iter()
        .find(|&&(k, _, _)| k == id)
        .map(|&(_, _, f)| f)
        .unwrap_or("")
}

pub struct Player {
    mpv: Option<Arc<Mpv>>,
    pub init_error: Option<String>,
    pub current: Option<StreamTarget>,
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
    pub frame: Option<Arc<RenderImage>>,
    old_frames: Vec<Arc<RenderImage>>,
    pub auto_crop: super::aspect::AutoCrop,
    pub show_stats: bool,
    in_pip: bool,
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
    fn new(_cx: &mut Context<Self>) -> Self {
        let s = store::settings_snapshot();
        Self {
            mpv: None,
            init_error: None,
            current: None,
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
            frame: None,
            old_frames: Vec::new(),
            auto_crop: super::aspect::AutoCrop::default(),
            show_stats: false,
            in_pip: false,
            keyboard_feedback: None,
            feedback_serial: 0,
            last_prop_notify: Instant::now(),
            _event_task: None,
        }
    }

    pub fn mpv(&self) -> Option<Arc<Mpv>> {
        self.mpv.clone()
    }

    pub fn is_live(&self) -> bool {
        self.current.is_some() && self.duration <= 0.0
    }

    pub fn feedback(&self) -> Option<(KeyboardFeedback, u64)> {
        self.keyboard_feedback
            .as_ref()
            .map(|(fb, _)| (*fb, self.feedback_serial))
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

    fn ensure_mpv(&mut self, cx: &mut Context<Self>) -> Option<Arc<Mpv>> {
        if let Some(m) = &self.mpv {
            return Some(m.clone());
        }
        let s = store::settings_snapshot();
        let hwdec = if s.hwdec { "auto-copy" } else { "no" };
        let deinterlace = if s.deinterlace { "yes" } else { "no" };
        let timeout = s.stream_timeout_secs.to_string();
        let vol = format!("{:.0}", self.volume);
        let af = eq_filter(&s.eq_preset);

        let mut opts: Vec<(&str, &str)> = vec![
            ("vo", "libmpv"),
            ("hwdec", hwdec),
            ("deinterlace", deinterlace),
            ("keep-open", "yes"),
            ("cache", "yes"),
            ("demuxer-max-bytes", "32MiB"),
            ("demuxer-max-back-bytes", "8MiB"),
            ("network-timeout", &timeout),
            ("volume", &vol),
            ("volume-max", "150"),
            ("osc", "no"),
            ("osd-level", "0"),
            ("terminal", "no"),
        ];
        if !af.is_empty() {
            opts.push(("af", af));
        }
        if s.auto_reconnect {
            opts.push((
                "stream-lavf-o",
                "reconnect=1,reconnect_streamed=1,reconnect_delay_max=5",
            ));
        }

        let (tx, mut rx) = futures::channel::mpsc::unbounded::<MpvEvent>();
        match Mpv::new(&opts, move |ev| {
            let _ = tx.unbounded_send(ev);
        }) {
            Ok(m) => {
                self.init_error = None;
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

    fn handle_event(&mut self, ev: MpvEvent, cx: &mut Context<Self>) {
        match ev {
            MpvEvent::FileLoaded => {
                self.loading = false;
                self.error = None;
                self.eof = false;
                self.refresh_idle_guard(cx);
                cx.notify();
            }
            MpvEvent::PlaybackRestart => {
                self.loading = false;
                self.buffering = false;
                self.refresh_idle_guard(cx);
                cx.notify();
            }
            MpvEvent::EndFile { eof, error } => {
                self.loading = false;
                self.buffering = false;
                self.eof = eof;
                if let Some(err) = error {
                    self.error = Some(err);
                }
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
                if store::settings_snapshot().aspect_mode == "auto" {
                    let bars = super::aspect::detect_bars(&vf.data, vf.width, vf.height);
                    self.auto_crop.feed(bars);
                }
                if let Some(buf) = image::RgbaImage::from_raw(vf.width, vf.height, vf.data) {
                    let img = Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(buf)]));
                    if let Some(prev) = self.frame.replace(img) {
                        self.old_frames.push(prev);
                        if self.old_frames.len() > 2 {
                            let drop_img = self.old_frames.remove(0);
                            cx.drop_image(drop_img, None);
                        }
                    }
                    crate::perf::add(&crate::perf::UI_FRAMES, 1);
                    crate::perf::add(&crate::perf::UI_HANDLE_US, t0.elapsed().as_micros() as u64);
                    cx.notify();
                }
            }
            MpvEvent::Shutdown => {}
        }
    }

    /// Starts playing an IPTV stream target directly in `libmpv`.
    pub fn play_target(&mut self, target: StreamTarget, cx: &mut Context<Self>) {
        let Some(mpv) = self.ensure_mpv(cx) else {
            return;
        };
        self.current = Some(target.clone());
        self.loading = true;
        self.buffering = false;
        self.error = None;
        self.eof = false;
        self.time = 0.0;
        self.duration = 0.0;
        self.auto_crop = super::aspect::AutoCrop::default();

        // Reset per-stream network headers cleanly before loading the new stream.
        let ua = target
            .headers
            .user_agent
            .as_deref()
            .unwrap_or(crate::http::BROWSER_UA);
        mpv.set("user-agent", ua);
        mpv.set("referrer", target.headers.referrer.as_deref().unwrap_or(""));

        let mut fields: Vec<String> = Vec::new();
        if let Some(origin) = &target.headers.origin {
            fields.push(format!("Origin: {origin}"));
        }
        if let Some(cookie) = &target.headers.cookie {
            fields.push(format!("Cookie: {cookie}"));
        }
        for (k, v) in &target.headers.extra {
            fields.push(format!("{k}: {v}"));
        }
        mpv.set("http-header-fields", &fields.join(","));
        if let Some(key) = &target.decryption_key {
            mpv.set("demuxer-lavf-o", &format!("decryption_key={key}"));
        } else {
            mpv.set("demuxer-lavf-o", "");
        }
        if let Some(ms) = target.network_caching_ms {
            let secs = (ms as f64 / 1000.0).clamp(1.0, 30.0);
            mpv.set_f64("demuxer-readahead-secs", secs);
        }

        let s = store::settings_snapshot();
        if let Some(proxy) = store::proxy_setting()
            && store::mpv_http_proxy(&proxy)
        {
            mpv.set("http-proxy", &proxy);
        } else {
            mpv.set("http-proxy", "");
        }
        mpv.set("network-timeout", &s.stream_timeout_secs.to_string());
        mpv.set_flag("pause", false);

        let play_url = crate::iptv::m3u::normalize_multicast_for_mpv(&target.url);
        if let Err(e) = mpv.command(&["loadfile", &play_url, "replace"]) {
            self.loading = false;
            self.error = Some(e.to_string());
            toast(cx, tf!("Stream error: {0}", e));
        }
        self.refresh_idle_guard(cx);
        cx.notify();
    }

    /// Convenience helper for playing a bare IPTV stream URL (used by quick test input).
    pub fn play_url(&mut self, url: String, title: Option<String>, cx: &mut Context<Self>) {
        let trimmed = url.trim().to_string();
        if trimmed.is_empty() {
            return;
        }
        let parsed = match url::Url::parse(&trimmed) {
            Ok(u) if matches!(u.scheme(), "http" | "https" | "rtmp" | "rtsp" | "udp" | "rtp") => u,
            Ok(u) => {
                let msg = format!("Unsupported stream scheme: {}", u.scheme());
                self.error = Some(msg.clone());
                toast(cx, msg);
                cx.notify();
                return;
            }
            Err(e) => {
                let msg = format!("Invalid URL: {e}");
                self.error = Some(msg.clone());
                toast(cx, msg);
                cx.notify();
                return;
            }
        };
        let label = title.unwrap_or_else(|| {
            parsed
                .path_segments()
                .and_then(|mut segs| segs.next_back())
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| parsed.host_str().unwrap_or("IPTV Stream").to_string())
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
            },
            cx,
        );
    }

    /// Plays a channel stored in SQLite, preferring its `LastPlay` mirror stream when available.
    pub fn play_channel_record(
        &mut self,
        ch: &crate::iptv::store::ChannelRecord,
        cx: &mut Context<Self>,
    ) {
        let streams = crate::iptv::store::channel_streams(ch.id);
        if streams.is_empty() {
            toast(cx, translate("No streams available for this channel"));
            return;
        }
        let idx =
            crate::iptv::store::preferred_stream_index(&streams, ch.last_stream_key.as_deref());
        let st = &streams[idx];
        if st.kind == crate::iptv::m3u::StreamKind::AceStream {
            toast(
                cx,
                translate("AceStream channel detected (AceStream Engine bridge arrives in Phase 2)"),
            );
            return;
        }
        if st
            .options
            .drm_scheme
            .is_some_and(crate::iptv::m3u::DrmScheme::is_unsupported_hardware_drm)
        {
            toast(
                cx,
                translate("This channel uses DRM (Widevine/PlayReady) which is not supported"),
            );
            return;
        }
        let _ = crate::iptv::store::record_last_play(&ch.channel_key, &st.stream_key);
        self.play_target(
            StreamTarget {
                id: ch.channel_key.clone(),
                title: ch.name.clone(),
                group: ch.group_name.clone(),
                url: st.url.clone(),
                logo: ch.logo.clone(),
                headers: st.options.headers.clone(),
                decryption_key: st.options.decryption_key.clone(),
                network_caching_ms: st.options.network_caching_ms,
            },
            cx,
        );
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        if let Some(target) = self.current.clone() {
            self.play_target(target, cx);
        }
    }

    pub fn stop(&mut self, cx: &mut Context<Self>) {
        if let Some(mpv) = &self.mpv {
            let _ = mpv.command(&["stop"]);
        }
        self.current = None;
        self.loading = false;
        self.buffering = false;
        self.paused = false;
        self.eof = false;
        self.error = None;
        if let Some(prev) = self.frame.take() {
            cx.drop_image(prev, None);
        }
        for img in self.old_frames.drain(..) {
            cx.drop_image(img, None);
        }
        self.refresh_idle_guard(cx);
        cx.notify();
    }

    pub fn set_paused(&mut self, paused: bool, cx: &mut Context<Self>) {
        self.paused = paused;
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
        store::update_settings(|s| s.volume = clamped);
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
            mpv.set("hwdec", if s.hwdec { "auto-copy" } else { "no" });
            mpv.set("deinterlace", if s.deinterlace { "yes" } else { "no" });
            mpv.set("af", eq_filter(&s.eq_preset));
        }
    }

    pub fn cycle_rotation(&mut self) {
        self.rotation = (self.rotation + 90) % 360;
        if let Some(mpv) = &self.mpv {
            mpv.set("video-rotate", &self.rotation.to_string());
        }
    }

    pub fn cycle_audio_track(&mut self, cx: &mut Context<Self>) {
        if let Some(mpv) = &self.mpv {
            let _ = mpv.command(&["cycle", "audio"]);
            toast(cx, translate("Cycle audio track"));
        }
    }

    pub fn cycle_subtitles(&mut self, cx: &mut Context<Self>) {
        if let Some(mpv) = &self.mpv {
            let _ = mpv.command(&["cycle", "sub"]);
            toast(cx, translate("Cycle subtitles"));
        }
    }

    pub fn screenshot(&mut self, cx: &mut Context<Self>) {
        let Some(mpv) = &self.mpv else { return };
        let dir = dirs::picture_dir()
            .unwrap_or_else(store::data_dir)
            .join("StreamTV");
        let _ = std::fs::create_dir_all(&dir);
        let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
        let path = dir.join(format!("streamtv-{stamp}.png"));
        let path_str = path.to_string_lossy().into_owned();
        match mpv.command(&["screenshot-to-file", &path_str, "video"]) {
            Ok(()) => toast(cx, tf!("Screenshot saved to {0}", path_str)),
            Err(e) => toast(cx, tf!("Screenshot failed: {0}", e)),
        }
    }

    pub fn set_in_pip(&mut self, in_pip: bool, cx: &mut Context<Self>) {
        self.in_pip = in_pip;
        self.refresh_idle_guard(cx);
        cx.notify();
    }

    pub fn refresh_idle_guard(&self, cx: &mut App) {
        let active = self.current.is_some() && !self.paused && !self.eof && self.error.is_none();
        if self.in_pip {
            crate::idle_inhibit::set_playing(cx, Some(false), Some(active));
        } else {
            crate::idle_inhibit::set_playing(cx, Some(active), None);
        }
    }
}

