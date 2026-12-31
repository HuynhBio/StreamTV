//! GPU video surface and IPTV OSD controls rendered directly over the `libmpv` frame.
use super::aspect;
use super::controller::{KeyboardFeedback, Player, VideoFrameState};
use super::surface::{self, NativeVideoSurface, RenderBackend};
use crate::i18n::{t as translate, tf};
use crate::iptv::epg::{self, NowNext};
use crate::store;
use crate::ui::*;
use gpui_kit::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

/// Minimal view that observes only `VideoFrameState` so 60 fps video frames repaint
/// the canvas directly without re-rendering `PlayerView`'s HUD, controls, or overlays.
struct VideoSurfaceView {
    player: Entity<Player>,
    video_frame: Entity<VideoFrameState>,
    surface_flags: Rc<Cell<(bool, bool)>>,
    mini_flag: Rc<Cell<bool>>,
    native_surface: Rc<RefCell<Option<NativeVideoSurface>>>,
    _frame_sub: Subscription,
}

impl VideoSurfaceView {
    fn new(
        player: Entity<Player>,
        video_frame: Entity<VideoFrameState>,
        surface_flags: Rc<Cell<(bool, bool)>>,
        mini_flag: Rc<Cell<bool>>,
        cx: &mut Context<Self>,
    ) -> Self {
        let _frame_sub = cx.observe(&video_frame, |this: &mut Self, _, cx| {
            let (pip, preview) = this.surface_flags.get();
            if !pip && !preview && this.player.read(cx).is_in_pip() {
                return;
            }
            cx.notify();
        });
        let native_surface = player.read(cx).native_surface_slot();
        Self {
            player,
            video_frame,
            surface_flags,
            mini_flag,
            native_surface,
            _frame_sub,
        }
    }

    fn sync_native_surface(&mut self, window: &Window, cx: &mut Context<Self>) {
        if !surface::native_gpu_requested() {
            return;
        }
        let (pip, preview) = self.surface_flags.get();
        let (has_mpv, backend, disabled, in_pip) = {
            let pl = self.player.read(cx);
            (
                pl.mpv().is_some(),
                pl.render_backend(),
                pl.native_gpu_disabled(),
                pl.is_in_pip(),
            )
        };
        if disabled || (has_mpv && backend == RenderBackend::Software) {
            *self.native_surface.borrow_mut() = None;
            return;
        }
        // While PiP is open, PiP owns the single shared native child surface for the main Player.
        let active_owner = pip || preview || !in_pip;
        if !active_owner {
            return;
        }
        let reparent_err = if let Some(surf) = self.native_surface.borrow_mut().as_mut() {
            let err = if let Some(cur_parent) = surface::parent_handle_id(window)
                && surf.parent_id() != Some(cur_parent)
            {
                surf.reparent(window).err().map(|e| e.to_string())
            } else {
                None
            };
            Some(err)
        } else {
            None
        };
        if let Some(err) = reparent_err {
            if let Some(msg) = err {
                self.player
                    .update(cx, |pl, cx| pl.record_native_surface_error(&msg, cx));
            }
            return;
        }
        // Do not allocate a second unattached child surface if `mpv` is already running.
        if has_mpv {
            return;
        }
        match NativeVideoSurface::create_child(window) {
            Ok(surf) => {
                let wid = surf.wid();
                *self.native_surface.borrow_mut() = Some(surf);
                self.player
                    .update(cx, |pl, _| pl.set_native_wid(Some(wid)));
            }
            Err(e) => {
                let msg = e.to_string();
                self.player
                    .update(cx, |pl, cx| pl.record_native_surface_error(&msg, cx));
            }
        }
    }
}

impl Render for VideoSurfaceView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_native_surface(window, cx);
        let vf = self.video_frame.read(cx);
        let frame = vf.frame.clone();
        let auto_trim = vf.auto_trim;
        let (mpv, vsize, backend, bound_wid, has_stream, has_error, in_pip, video_suspended) = {
            let pl = self.player.read(cx);
            (
                pl.mpv(),
                pl.video_size,
                pl.render_backend(),
                pl.bound_wid(),
                pl.current.is_some(),
                pl.error.is_some(),
                pl.is_in_pip(),
                pl.is_video_suspended(),
            )
        };
        let (pip, preview) = self.surface_flags.get();
        let compact_chrome = pip || preview;
        let mini = !compact_chrome && self.mini_flag.get();
        let ui = *cx.global::<crate::ui::app::UiState>();
        let p = pal(cx);
        let corner_r = if compact_chrome || mini || ui.fullscreen || ui.compact {
            px(0.)
        } else {
            p.layout.panel_radius
        };
        let img_corners = Corners::all(corner_r);
        let aspect_mode = aspect::Mode::parse(&store::settings_snapshot().aspect_mode);
        let scale = window.scale_factor();
        let active_owner = pip || preview || !in_pip;
        let visible_in_window = active_owner && (!video_suspended || pip || preview);
        let view_wid = self
            .native_surface
            .borrow()
            .as_ref()
            .map(NativeVideoSurface::wid);
        let show_native = surface::should_show_native_surface(
            backend,
            bound_wid,
            view_wid,
            has_stream,
            has_error,
            visible_in_window,
        );
        let native_surface = self.native_surface.clone();

        canvas(
            move |bounds, _, _| {
                if active_owner
                    && let Some(surf) = native_surface.borrow_mut().as_mut()
                {
                    if show_native {
                        surf.set_bounds(
                            f32::from(bounds.origin.x),
                            f32::from(bounds.origin.y),
                            f32::from(bounds.size.width),
                            f32::from(bounds.size.height),
                            scale,
                        );
                        surf.set_visible(true);
                    } else {
                        surf.set_visible(false);
                    }
                }
                if backend == RenderBackend::Software
                    && let Some(m) = &mpv
                {
                    let aw = (f32::from(bounds.size.width) * scale).max(16.0);
                    let ah = (f32::from(bounds.size.height) * scale).max(16.0);
                    let (vw, vh) = (vsize.0 as f32, vsize.1 as f32);
                    if vw > 0.0 && vh > 0.0 {
                        let k = (aw / vw).min(ah / vh).clamp(0.25, 1.0);
                        m.set_render_size((vw * k) as u32, (vh * k) as u32);
                    } else {
                        m.set_render_size((aw as u32).min(1920), (ah as u32).min(1080));
                    }
                }
            },
            move |bounds, _, window, _| {
                if show_native {
                    return;
                }
                if let Some(f) = frame {
                    let dims = f.size(0);
                    let fsize = (i32::from(dims.width) as f32, i32::from(dims.height) as f32);
                    let (region, fit) = aspect::resolve(
                        aspect_mode,
                        fsize,
                        (vsize.0 as f32, vsize.1 as f32),
                        auto_trim,
                    );
                    let layout = aspect::layout(
                        (f32::from(bounds.size.width), f32::from(bounds.size.height)),
                        fsize,
                        region,
                        fit,
                    );
                    let (x, y, w, h) = layout;
                    let image = Bounds::new(bounds.origin + point(px(x), px(y)), size(px(w), px(h)));
                    let s = window.scale_factor();
                    let snap = |b: Bounds<Pixels>| {
                        let x0 = (f32::from(b.origin.x) * s).round() / s;
                        let y0 = (f32::from(b.origin.y) * s).round() / s;
                        let x1 =
                            ((f32::from(b.origin.x) + f32::from(b.size.width)) * s).round() / s;
                        let y1 =
                            ((f32::from(b.origin.y) + f32::from(b.size.height)) * s).round() / s;
                        Bounds::new(
                            point(px(x0), px(y0)),
                            size(px((x1 - x0).max(0.0)), px((y1 - y0).max(0.0))),
                        )
                    };
                    let image = snap(image);
                    let picture_area = {
                        let (px_, py_, pw_, ph_) = region.in_frame(layout);
                        let inset = 1.0 / s;
                        Bounds::new(
                            bounds.origin + point(px(px_ + inset), px(py_ + inset)),
                            size(
                                px((pw_ - 2.0 * inset).max(0.0)),
                                px((ph_ - 2.0 * inset).max(0.0)),
                            ),
                        )
                    };
                    let clip = snap(bounds.intersect(&picture_area));
                    let _ = window.paint_image(clip, image, img_corners, f, 0, false);
                }
            },
        )
        .absolute()
        .size_full()
    }
}

const OSD_MOUSE_MOVE_THROTTLE: Duration = Duration::from_millis(150);

/// Returns `true` when mouse movement should reset the OSD hide timer and trigger a HUD repaint.
/// While controls are already visible, moves within 150 ms are ignored so dragging the pointer
/// across the video spawns at most ~6 timers/sec instead of 60–120/sec.
pub fn should_notify_on_mouse_move(
    controls_visible: bool,
    last_activity: Instant,
    now: Instant,
) -> bool {
    !controls_visible || now.saturating_duration_since(last_activity) >= OSD_MOUSE_MOVE_THROTTLE
}

pub struct PlayerView {
    pub player: Entity<Player>,
    pub pip: bool,
    pub preview: bool,
    pub mini_flag: Rc<Cell<bool>>,
    surface_flags: Rc<Cell<(bool, bool)>>,
    video_surface: Entity<VideoSurfaceView>,
    hovering: bool,
    last_channel_id: Option<String>,
    fav_cache_key: Option<String>,
    fav_cache_gen: u64,
    active_fav: bool,
    now_next: NowNext,
    epg_refreshed_at: Instant,
    last_activity: Instant,
    hide_task: Option<Task<()>>,
    _sub: Subscription,
}

impl PlayerView {
    pub fn new(player: Entity<Player>, cx: &mut Context<Self>) -> Self {
        let sub = cx.observe(&player, |this: &mut Self, pl, cx| {
            let p_ref = pl.read(cx);
            // Skip main-window PlayerView repaints while video is rendered in the floating PiP window.
            if !this.pip && !this.preview && p_ref.is_in_pip() {
                return;
            }
            let next_id = p_ref.current.as_ref().map(|c| c.id.clone());
            if next_id != this.last_channel_id {
                this.last_channel_id = next_id;
                if !this.pip && !this.preview {
                    this.refresh_epg(p_ref);
                }
                this.poke(cx);
            }
            cx.notify();
        });
        let mini_flag = Rc::new(Cell::new(false));
        let surface_flags = Rc::new(Cell::new((false, false)));
        let video_frame = player.read(cx).video_frame.clone();
        let video_surface = cx.new({
            let pl = player.clone();
            let sf = surface_flags.clone();
            let mf = mini_flag.clone();
            move |cx| VideoSurfaceView::new(pl, video_frame, sf, mf, cx)
        });
        Self {
            player,
            pip: false,
            preview: false,
            mini_flag,
            surface_flags,
            video_surface,
            hovering: false,
            last_channel_id: None,
            fav_cache_key: None,
            fav_cache_gen: 0,
            active_fav: false,
            now_next: NowNext::default(),
            epg_refreshed_at: Instant::now()
                .checked_sub(Duration::from_secs(60))
                .unwrap_or_else(Instant::now),
            last_activity: Instant::now(),
            hide_task: None,
            _sub: sub,
        }
    }

    fn refresh_epg(&mut self, pl: &Player) {
        self.epg_refreshed_at = Instant::now();
        let offset = store::settings_snapshot().epg_offset_hours;
        if let Some(ch) = &pl.active_channel {
            self.now_next = epg::now_next_for_channel(ch.tvg_id.as_deref(), &ch.name, offset);
        } else if let Some(cur) = &pl.current {
            self.now_next = epg::now_next_for_channel(None, &cur.title, offset);
        } else {
            self.now_next = NowNext::default();
        }
    }

    fn poke(&mut self, cx: &mut Context<Self>) {
        self.last_activity = Instant::now();
        let hide_ms = store::settings_snapshot().controls_hide_ms.max(800);
        self.hide_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(hide_ms))
                .await;
            let _ = this.update(cx, |_, cx| cx.notify());
        }));
    }

    fn show_controls(&self, p: &Player) -> bool {
        if p.current.is_none() || p.paused || p.loading || p.error.is_some() {
            return true;
        }
        let hide_ms = store::settings_snapshot().controls_hide_ms.max(800);
        self.last_activity.elapsed() < Duration::from_millis(hide_ms)
    }
}

pub fn expand_button(player: Entity<Player>) -> impl IntoElement {
    div()
        .id("pip-expand")
        .flex()
        .items_center()
        .justify_center()
        .size(px(28.))
        .rounded_md()
        .cursor_pointer()
        .hover(|s| s.bg(hsla(0., 0., 1., 0.15)))
        .child(icon("maximize").size_4().text_color(white()))
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            let _ = &player;
            crate::ui::pip::close(window, cx);
            if let Some(main) = crate::ui::pip::main_window(cx) {
                let _ = main.update(cx, |_, w, _| {
                    crate::ui::app::restore_window(w);
                    w.activate_window();
                });
            }
        })
}

impl Render for PlayerView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::perf::add(&crate::perf::VIEW_RENDERS, 1);
        if !self.pip && !self.preview && self.epg_refreshed_at.elapsed() >= Duration::from_secs(30)
        {
            let pl_ref = self.player.read(cx);
            if pl_ref.current.is_some() {
                self.refresh_epg(pl_ref);
            }
        }
        let pl = self.player.read(cx);
        let vsize = pl.video_size;
        let current = pl.current.clone();
        let loading = pl.loading;
        let buffering = pl.buffering;
        let paused = pl.paused;
        let muted = pl.muted;
        let volume = pl.volume;
        let fps = pl.fps;
        let error = pl.error.clone();
        let is_live = pl.is_live();
        let is_recording = pl.is_recording();
        let rec_secs = pl.recording_elapsed_secs();
        let show_stats = pl.show_stats;
        let feedback = pl.feedback();
        let failover_notice = pl.failover_notice.clone();
        let stream_count = pl.streams.len();
        let stream_healths: Vec<Option<crate::iptv::health::HealthStatus>> =
            pl.streams.iter().map(|s| s.health_status).collect();
        let active_stream_idx = pl.active_stream_idx;
        let source_name = pl.active_source_name().map(str::to_string);
        let codec_summary = pl.active_codec_summary();
        let video_track_count = pl.video_tracks().len();
        let audio_track_count = pl.audio_tracks().len();
        let sub_track_count = pl.sub_tracks().len();
        let active_channel_key = pl.active_channel.as_ref().map(|c| c.channel_key.clone());
        let active_key = active_channel_key.as_deref();
        let channel_number = pl
            .active_channel
            .as_ref()
            .map(|c| c.number)
            .filter(|&n| n > 0);
        let cat_gen = crate::ui::app::catalog_generation();
        if self.fav_cache_key.as_deref() != active_key || self.fav_cache_gen != cat_gen {
            let gen_changed = self.fav_cache_gen != cat_gen;
            self.fav_cache_key = active_key.map(str::to_string);
            self.fav_cache_gen = cat_gen;
            self.active_fav = active_key
                .and_then(crate::iptv::store::find_channel_by_key)
                .is_some_and(|c| c.favorite);
            if gen_changed && !self.pip && !self.preview && pl.current.is_some() {
                self.refresh_epg(pl);
            }
        }
        let active_fav = self.active_fav;
        let show_controls = self.show_controls(pl);

        let settings = store::settings_snapshot();
        let double_click_fullscreen = settings.double_click_fullscreen;
        let pip = self.pip;
        let preview = self.preview;
        self.surface_flags.set((pip, preview));
        let compact_chrome = pip || preview;
        let mini = !compact_chrome && self.mini_flag.get();
        let ui = *cx.global::<crate::ui::app::UiState>();
        let p = pal(cx);
        let corner_r = if compact_chrome || mini || ui.fullscreen || ui.compact {
            px(0.)
        } else {
            p.layout.panel_radius
        };

        let surface = div()
            .absolute()
            .inset_0()
            .rounded(corner_r)
            .bg(black())
            .child(self.video_surface.clone());

        let mut root = div()
            .id(if pip {
                "player-pip"
            } else if preview {
                "player-preview"
            } else {
                "player-main"
            })
            .relative()
            .size_full()
            .rounded(corner_r)
            .overflow_hidden()
            .bg(black())
            .when(corner_r > px(0.) && p.preset == UiPreset::Glass, |d| {
                d.border_1().border_color(p.border_strong)
            })
            .when(corner_r > px(0.) && p.preset == UiPreset::Tiling, |d| {
                d.border(px(1.5)).border_color(if ui.tiling_focus == 0 {
                    p.accent
                } else {
                    p.border
                })
            })
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                this.hovering = *hovered;
                if *hovered {
                    this.poke(cx);
                }
                cx.notify();
            }))
            .on_mouse_move(cx.listener(|this, _, _, cx| {
                let controls_visible = this.show_controls(this.player.read(cx));
                if should_notify_on_mouse_move(controls_visible, this.last_activity, Instant::now())
                {
                    this.poke(cx);
                    cx.notify();
                }
            }))
            .when(settings.video_wheel_volume || compact_chrome, |d| {
                d.on_scroll(cx.listener(|this, ev: &ScrollEvent, _, cx| {
                    let dy = match ev.delta {
                        ScrollDelta::Lines(pt) => pt.y,
                        ScrollDelta::Pixels(pt) => f32::from(pt.y) / 24.0,
                    };
                    if dy.abs() > 0.01 {
                        let step = if dy > 0.0 { 5.0 } else { -5.0 };
                        this.player.update(cx, |pl, cx| {
                            pl.set_volume(pl.volume + step);
                            pl.show_keyboard_feedback(KeyboardFeedback::Volume(pl.volume), cx);
                        });
                        this.poke(cx);
                    }
                }))
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                    if pip {
                        if ev.click_count == 2 {
                            crate::ui::pip::return_to_main(window, cx);
                        } else {
                            crate::ui::pip::begin_window_move(window);
                        }
                        return;
                    }
                    if preview {
                        if ev.click_count == 2 {
                            window.zoom_window();
                        }
                        return;
                    }
                    if mini {
                        crate::ui::app::go_to(crate::ui::app::Route::Tv, window, cx);
                        return;
                    }
                    if ev.click_count == 2 && double_click_fullscreen {
                        crate::ui::app::toggle_fullscreen(window, cx);
                    } else if cx.global::<crate::ui::app::UiState>().compact && ev.click_count == 1 {
                        crate::ui::pip::begin_window_move(window);
                    } else if this.player.read(cx).current.is_some() {
                        this.player
                            .update(cx, |pl, cx| pl.toggle_pause_with_feedback(cx));
                    }
                }),
            )
            .child(surface);

        // Idle empty state when no stream is loaded
        if current.is_none() && error.is_none() {
            let mpv_ok = super::mpv::available();
            root = root.child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(12.))
                    .px_8()
                    .child(logo(px(56.)))
                    .child(
                        div()
                            .text_size(px(16.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.text)
                            .child("StreamTV"),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(p.text2)
                            .max_w(px(440.))
                            .text_center()
                            .child(
                                translate(
                                    "Paste a direct IPTV stream URL (HLS, MPEG-TS, HTTP, RTMP, RTSP) to test libmpv playback",
                                )
                                .to_string(),
                            ),
                    )
                    .child(
                        div()
                            .mt_1()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .px(px(10.))
                            .py(px(4.))
                            .rounded_full()
                            .bg(p.surface)
                            .border_1()
                            .border_color(p.border)
                            .font_family(MONO_FONT)
                            .text_size(px(11.))
                            .text_color(if mpv_ok { p.status_live } else { p.status_rec })
                            .child(
                                div()
                                    .size(px(6.))
                                    .rounded_full()
                                    .bg(if mpv_ok { p.status_live } else { p.status_rec }),
                            )
                            .child(format!(
                                "libmpv: {}",
                                if mpv_ok {
                                    translate("Ready")
                                } else {
                                    translate("Unavailable")
                                }
                            )),
                    ),
            );
        }

        // Loading / buffering spinner (with failover or AceStream status when active)
        if loading || buffering {
            let status_text = failover_notice.clone().unwrap_or_else(|| {
                translate(if loading {
                    "Connecting…"
                } else {
                    "Buffering…"
                })
                .to_string()
            });
            root = root.child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(10.))
                    .child(spinner(cx))
                    .child(
                        div()
                            .px(px(12.))
                            .py(px(5.))
                            .rounded_full()
                            .bg(p.hud)
                            .border_1()
                            .border_color(p.border_strong)
                            .shadow_md()
                            .font_family(MONO_FONT)
                            .text_size(px(11.))
                            .text_color(p.text)
                            .child(status_text),
                    ),
            );
        }

        // Error overlay
        if let Some(err) = error {
            let player_reload = self.player.clone();
            root = root.child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(corner_r)
                    .bg(hsla(0., 0., 0., 0.72))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .px_6()
                    .child(
                        div()
                            .max_w(px(440.))
                            .p(px(20.))
                            .rounded(px(10.))
                            .bg(p.surface)
                            .border_1()
                            .border_color(p.border_strong)
                            .shadow_2xl()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(12.))
                            .child(icon("circle-alert").size_8().text_color(p.status_rec))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(p.text)
                                    .text_center()
                                    .child(err),
                            )
                            .child(
                                div()
                                    .id("retry-stream")
                                    .h(px(30.))
                                    .px(px(14.))
                                    .rounded(px(6.))
                                    .bg(p.accent.opacity(0.16))
                                    .border_1()
                                    .border_color(p.border_active)
                                    .hover(move |s| s.bg(p.accent.opacity(0.24)))
                                    .flex()
                                    .items_center()
                                    .text_color(p.accent)
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .cursor_pointer()
                                    .child(translate("Reload").to_string())
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        player_reload.update(cx, |pl, cx| pl.reload(cx));
                                    }),
                            ),
                    ),
            );
        }

        let show_main_hud = show_controls && !compact_chrome && !mini && current.is_some();

        // Top & Bottom Edge Vignettes (opacity 0.7) revealed with HUD for legibility over bright frames
        if show_main_hud {
            root = root
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .h(px(96.))
                        .rounded_t(corner_r)
                        .bg(linear_gradient(
                            180.,
                            linear_color_stop(hsla(0., 0., 0., 0.70), 0.),
                            linear_color_stop(hsla(0., 0., 0., 0.), 1.),
                        )),
                )
                .child(
                    div()
                        .absolute()
                        .bottom_0()
                        .left_0()
                        .right_0()
                        .h(px(156.))
                        .rounded_b(corner_r)
                        .bg(linear_gradient(
                            180.,
                            linear_color_stop(hsla(0., 0., 0., 0.), 0.),
                            linear_color_stop(hsla(0., 0., 0., 0.72), 1.),
                        )),
                );
        }

        // Top-Left Frosted Status Pill (12px inset): LIVE dot + LIVE + Channel Name + Quality Badge + Mirror Switcher
        if show_main_hud
            && let Some(cur) = &current
        {
            let pl_src = self.player.clone();
            let qual_badge = if vsize.1 >= 2000.0 {
                Some(("4K", true))
            } else if vsize.1 >= 1000.0 {
                Some(("FHD", false))
            } else if vsize.1 >= 700.0 {
                Some(("HD", false))
            } else {
                crate::ui::pages::tv::detect_quality_badge(&cur.title)
            };

            root = root.child(
                div()
                    .absolute()
                    .top(px(12.))
                    .left(px(12.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .px(px(12.))
                            .py(px(6.))
                            .rounded_full()
                            .bg(p.hud)
                            .border_1()
                            .border_color(p.border_strong)
                            .shadow_md()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .when(is_live, |d| {
                                d.child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(5.))
                                        .flex_none()
                                        .child(
                                            div()
                                                .size(px(7.))
                                                .rounded_full()
                                                .bg(p.status_live),
                                        )
                                        .child(
                                            div()
                                                .font_family(MONO_FONT)
                                                .text_size(px(10.))
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(p.status_live)
                                                .child(translate("LIVE").to_string()),
                                        ),
                                )
                            })
                            .when_some(channel_number, |d, num| {
                                d.child(
                                    div()
                                        .font_family(MONO_FONT)
                                        .text_size(px(11.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(p.text3)
                                        .child(format!("#{num}")),
                                )
                            })
                            .child(
                                div()
                                    .max_w(px(280.))
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.text)
                                    .truncate()
                                    .child(cur.title.clone()),
                            )
                            .when_some(qual_badge, |d, (tag, is_4k)| {
                                let col = if is_4k { p.accent_4k } else { p.accent };
                                d.child(
                                    div()
                                        .px(px(5.))
                                        .py(px(1.))
                                        .rounded(px(4.))
                                        .bg(col.opacity(0.16))
                                        .font_family(MONO_FONT)
                                        .text_size(px(10.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(col)
                                        .child(tag),
                                )
                            }),
                    )
                    // Compact mirror source switcher pills when channel has multiple backup streams
                    .when(stream_count > 1, |row| {
                        row.child(
                            div()
                                .px(px(6.))
                                .py(px(4.))
                                .rounded_full()
                                .bg(p.hud)
                                .border_1()
                                .border_color(p.border_strong)
                                .shadow_md()
                                .flex()
                                .items_center()
                                .gap(px(4.))
                                .children((0..stream_count.min(6)).map(|idx| {
                                    let active = idx == active_stream_idx;
                                    let pl_s = pl_src.clone();
                                    let dot: Option<Hsla> = stream_healths
                                        .get(idx)
                                        .copied()
                                        .flatten()
                                        .map(|st| match st {
                                            crate::iptv::health::HealthStatus::Ok => p.status_live,
                                            crate::iptv::health::HealthStatus::Slow => p.accent_4k,
                                            crate::iptv::health::HealthStatus::Dead => p.status_rec,
                                        });
                                    div()
                                        .id(SharedString::from(format!("osd-src-{idx}")))
                                        .px(px(7.))
                                        .py(px(2.))
                                        .rounded_full()
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .gap(px(4.))
                                        .font_family(MONO_FONT)
                                        .text_size(px(10.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .when(active, |b| {
                                            b.bg(p.accent.opacity(0.18))
                                                .border_1()
                                                .border_color(p.border_active)
                                                .text_color(p.accent)
                                        })
                                        .when(!active, |b| {
                                            b.border_1()
                                                .border_color(transparent_black())
                                                .text_color(p.text2)
                                                .hover(move |s| s.bg(p.hover).text_color(p.text))
                                        })
                                        .when_some(dot, |b, col| {
                                            b.child(div().size(px(5.)).rounded_full().bg(col))
                                        })
                                        .child(format!("S{}", idx + 1))
                                        .on_click(move |_, _, cx| {
                                            cx.stop_propagation();
                                            pl_s.update(cx, |pl, cx| pl.switch_stream(idx, cx));
                                        })
                                })),
                        )
                    }),
            );
        }

        // Top-Right Persistent Recording Pill (12px inset, tinted red pill + REC + HH:MM:SS mono timer)
        if is_recording {
            let rec_time = format!(
                "{:02}:{:02}:{:02}",
                rec_secs / 3600,
                (rec_secs % 3600) / 60,
                rec_secs % 60
            );
            let pl_stop_rec = self.player.clone();
            root = root.child(
                div()
                    .id("rec-pill")
                    .absolute()
                    .top(px(12.))
                    .right(px(12.))
                    .px(px(10.))
                    .py(px(5.))
                    .rounded_full()
                    .bg(p.status_rec.opacity(0.20))
                    .border_1()
                    .border_color(p.status_rec.opacity(0.50))
                    .shadow_md()
                    .cursor_pointer()
                    .hover(move |s| s.bg(p.status_rec.opacity(0.32)))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(div().size(px(7.)).rounded_full().bg(p.status_rec))
                    .child(
                        div()
                            .font_family(MONO_FONT)
                            .text_size(px(10.5))
                            .font_weight(FontWeight::BOLD)
                            .text_color(p.status_rec)
                            .child("REC"),
                    )
                    .child(
                        div()
                            .font_family(MONO_FONT)
                            .text_size(px(11.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(white())
                            .child(rec_time),
                    )
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        pl_stop_rec.update(cx, |p, cx| p.stop_recording(cx));
                    }),
            );
        }

        // Floating Stats Overlay (Top-Left below status pill, 280px width, 2-col JetBrains Mono + Buffer Health bar)
        if show_stats
            && let Some(cur) = &current
        {
            let stats_top = if show_main_hud { px(54.) } else { px(12.) };
            let res_str = if vsize.0 > 0.0 && vsize.1 > 0.0 {
                format!("{:.0}×{:.0}", vsize.0, vsize.1)
            } else {
                "—".into()
            };
            let fps_str = if fps > 0.5 {
                format!("{fps:.2} fps")
            } else {
                "—".into()
            };
            let buf_pct: f32 = if loading {
                0.08
            } else if buffering {
                0.38
            } else {
                0.96
            };
            let buf_col = if loading {
                p.status_rec
            } else if buffering {
                p.accent_4k
            } else {
                p.status_live
            };
            let buf_label = format!("{:.0}%", buf_pct * 100.0);

            root = root.child(
                div()
                    .absolute()
                    .top(stats_top)
                    .left(px(12.))
                    .w(px(280.))
                    .p(px(12.))
                    .rounded(px(10.))
                    .bg(p.hud)
                    .border_1()
                    .border_color(p.border_strong)
                    .shadow_lg()
                    .font_family(MONO_FONT)
                    .text_size(px(11.))
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .pb(px(6.))
                            .border_b_1()
                            .border_color(p.border)
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.text)
                                    .truncate()
                                    .child(cur.title.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(10.))
                                    .text_color(p.accent)
                                    .flex_none()
                                    .child("STATS"),
                            ),
                    )
                    .child(stats_kv("Resolution", res_str, p))
                    .child(stats_kv("Frame Rate", fps_str, p))
                    .when(!codec_summary.is_empty(), |d| {
                        d.child(stats_kv("Codec", codec_summary.clone(), p))
                    })
                    .when(stream_count > 0, |d| {
                        let src_val = match source_name.as_deref() {
                            Some(n) if !n.is_empty() => {
                                format!("{}/{stream_count} · {n}", active_stream_idx + 1)
                            }
                            _ => format!("{}/{stream_count}", active_stream_idx + 1),
                        };
                        d.child(stats_kv("Source", src_val, p))
                    })
                    .child(stats_kv(
                        "Aspect",
                        translate(aspect::label(&settings.aspect_mode)).to_string(),
                        p,
                    ))
                    .child(stats_kv(
                        "Audio",
                        format!("{volume:.0}%{}", if muted { " (mute)" } else { "" }),
                        p,
                    ))
                    .child(stats_kv(
                        "Decode",
                        format!(
                            "hw:{} · deint:{}",
                            if settings.hwdec { "on" } else { "off" },
                            if settings.deinterlace { "on" } else { "off" }
                        ),
                        p,
                    ))
                    // Buffer Health progress bar (status_live Emerald)
                    .child(
                        div()
                            .pt(px(6.))
                            .border_t_1()
                            .border_color(p.border)
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_size(px(10.5))
                                            .text_color(p.text3)
                                            .child(translate("Buffer Health").to_string()),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(10.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(buf_col)
                                            .child(buf_label),
                                    ),
                            )
                            .child(
                                div()
                                    .h(px(4.))
                                    .w_full()
                                    .rounded_full()
                                    .bg(p.bg)
                                    .overflow_hidden()
                                    .child(div().h_full().w(relative(buf_pct)).bg(buf_col)),
                            ),
                    ),
            );
        }

        // Keyboard feedback badge
        if let Some((fb, _)) = feedback {
            let label = match fb {
                KeyboardFeedback::Volume(v) => format!("{v:.0}%"),
                KeyboardFeedback::Play => translate("Play").to_string(),
                KeyboardFeedback::Pause => translate("Pause").to_string(),
                KeyboardFeedback::Mute(true) => translate("Mute / Unmute").to_string(),
                KeyboardFeedback::Mute(false) => format!("{volume:.0}%"),
            };
            root = root.child(
                div()
                    .absolute()
                    .top(px(20.))
                    .left_0()
                    .right_0()
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .px(px(14.))
                            .py(px(6.))
                            .rounded_full()
                            .bg(p.hud)
                            .border_1()
                            .border_color(p.border_strong)
                            .shadow_lg()
                            .font_family(MONO_FONT)
                            .text_size(px(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.text)
                            .child(label),
                    ),
            );
        }

        // Bottom Floating HUD (12px inset, 10px radius, bg_hud, border_strong, 10px 14px padding)
        if show_main_hud
            && let Some(cur) = current
        {
            let now_next = self.now_next.clone();
            let now_ts = chrono::Utc::now().timestamp();
            let pl_play = self.player.clone();
            let pl_back = self.player.clone();
            let pl_fwd = self.player.clone();
            let pl_live = self.player.clone();
            let pl_reload = self.player.clone();
            let pl_mute = self.player.clone();
            let pl_vol = self.player.clone();
            let pl_rec = self.player.clone();
            let pl_qual = self.player.clone();
            let pl_aud = self.player.clone();
            let pl_sub = self.player.clone();
            let pl_rot = self.player.clone();
            let pl_shot = self.player.clone();
            let ext_url = cur.url.clone();
            let ext_title = cur.title.clone();
            let cur_aspect = settings.aspect_mode.clone();

            let (prog_title, prog_time, prog_frac) = if let Some(np) = &now_next.now {
                let range = format!(
                    "{} – {}",
                    crate::ui::pages::epg::format_hm(np.start_ts),
                    crate::ui::pages::epg::format_hm(np.stop_ts)
                );
                (np.title.clone(), range, np.progress_at(now_ts))
            } else {
                let sub = if !cur.group.is_empty() {
                    cur.group.clone()
                } else {
                    String::new()
                };
                (
                    SharedString::from(cur.title.clone()),
                    sub,
                    if is_live { 1.0 } else { 0.0 },
                )
            };

            let next_prog_hint = now_next.next.as_ref().map(|nx| {
                format!(
                    "{} {} · {}",
                    translate("Next"),
                    crate::ui::pages::epg::format_hm(nx.start_ts),
                    nx.title
                )
            });

            let quality_pill_text = if vsize.0 > 0.0 && vsize.1 > 0.0 {
                if fps > 1.0 {
                    Some(format!("{:.0}p{:.0}", vsize.1, fps))
                } else {
                    Some(format!("{:.0}p", vsize.1))
                }
            } else if video_track_count > 1 {
                Some("HD".into())
            } else {
                None
            };
            let quality_is_4k = vsize.1 >= 2000.0;
            let aspect_short = aspect_short_label(&cur_aspect);
            let vol_frac: f32 = if muted {
                0.0
            } else {
                ((volume / 100.0) as f32).clamp(0.0, 1.0)
            };

            let is_glass = p.preset == UiPreset::Glass;
            let is_matte = p.preset == UiPreset::Matte;
            let is_tiling = p.preset == UiPreset::Tiling;

            let hud_card = div()
                .w_full()
                .when(is_glass, |d| d.max_w(px(896.)).mx_auto())
                .px(px(14.))
                .py(px(10.))
                .rounded(p.layout.hud_radius)
                .bg(p.hud)
                .border_1()
                .border_color(p.border_strong)
                .shadow_lg()
                .when(is_tiling, |d| d.font_family(MONO_FONT))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .flex()
                .flex_col()
                .gap(px(10.))
                    // Top Row: Current Program Title (left) + Monospace Time Range (right) + Gradient Progress Bar
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(12.))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(8.))
                                            .min_w_0()
                                            .flex_1()
                                            .when(is_tiling, |r| {
                                                r.child(
                                                    div()
                                                        .px(px(5.))
                                                        .py(px(1.))
                                                        .rounded(px(4.))
                                                        .bg(p.status_live.opacity(0.18))
                                                        .text_size(px(9.5))
                                                        .font_weight(FontWeight::BOLD)
                                                        .text_color(p.status_live)
                                                        .child("[AUDIO]"),
                                                )
                                            })
                                            .child(
                                                div()
                                                    .text_size(px(12.5))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(p.text)
                                                    .truncate()
                                                    .child(prog_title),
                                            )
                                            .when_some(next_prog_hint, |row, hint| {
                                                row.child(
                                                    div()
                                                        .text_size(px(11.))
                                                        .text_color(p.text3)
                                                        .truncate()
                                                        .child(hint),
                                                )
                                            }),
                                    )
                                    .when(!prog_time.is_empty(), |row| {
                                        row.child(
                                            div()
                                                .flex_none()
                                                .font_family(MONO_FONT)
                                                .text_size(px(11.))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(p.text2)
                                                .child(prog_time),
                                        )
                                    }),
                            )
                            // Progress bar (3px in Glass/Matte, 4px in Obsidian/Tiling)
                            .child(
                                div()
                                    .h(px(if is_glass || is_matte { 3. } else { 4. }))
                                    .w_full()
                                    .rounded_full()
                                    .bg(p.bg)
                                    .overflow_hidden()
                                    .child(div().h_full().w(relative(prog_frac)).bg(
                                        linear_gradient(
                                            90.,
                                            linear_color_stop(p.accent_secondary, 0.),
                                            linear_color_stop(p.accent, 1.),
                                        ),
                                    )),
                            ),
                    )
                    // Bottom Controls Row
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            // Left Controls: Play/Pause, Prev/Next Channel, -30/+30, LIVE sync pill, Volume group
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .min_w_0()
                                    // Prominent Play/Pause (White circular in Glass, Indigo in Matte, Elevated in Obsidian/Tiling)
                                    .child(
                                        div()
                                            .id("osd-play")
                                            .flex()
                                            .flex_none()
                                            .items_center()
                                            .justify_center()
                                            .size(px(if is_glass { 34. } else { 32. }))
                                            .rounded(p.layout.btn_radius)
                                            .when(is_glass, |d| {
                                                d.bg(white()).hover(|s| s.opacity(0.9))
                                            })
                                            .when(is_matte, |d| {
                                                d.bg(p.accent).hover(move |s| {
                                                    s.bg(p.accent_secondary)
                                                })
                                            })
                                            .when(!is_glass && !is_matte, |d| {
                                                d.bg(p.surface2)
                                                    .border_1()
                                                    .border_color(p.border)
                                                    .hover(move |s| {
                                                        s.bg(p.hover).border_color(p.border_strong)
                                                    })
                                            })
                                            .cursor_pointer()
                                            .child(
                                                icon(if paused {
                                                    "play-fill"
                                                } else {
                                                    "pause-fill"
                                                })
                                                .size(px(15.))
                                                .text_color(if is_glass {
                                                    rgb(0x090b0e).into()
                                                } else if is_matte {
                                                    white()
                                                } else {
                                                    p.text
                                                }),
                                            )
                                            .on_click(move |_, _, cx| {
                                                cx.stop_propagation();
                                                pl_play.update(cx, |pl, cx| pl.toggle_pause(cx));
                                            }),
                                    )
                                    // Prev / Next channel
                                    .child(osd_btn("osd-prev-ch", "skip-back", p, |_, _, cx| {
                                        crate::ui::app::step_channel(-1, cx);
                                    }))
                                    .child(osd_btn("osd-next-ch", "skip-forward", p, |_, _, cx| {
                                        crate::ui::app::step_channel(1, cx);
                                    }))
                                    // Timeshift -30s / +30s
                                    .child(
                                        div()
                                            .id("osd-ts-back")
                                            .h(px(26.))
                                            .px(px(6.))
                                            .rounded(px(6.))
                                            .flex()
                                            .items_center()
                                            .cursor_pointer()
                                            .font_family(MONO_FONT)
                                            .text_size(px(10.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(p.text2)
                                            .hover(move |s| s.bg(p.hover).text_color(p.text))
                                            .child("-30s")
                                            .on_click(move |_, _, cx| {
                                                cx.stop_propagation();
                                                pl_back.update(cx, |pl, cx| {
                                                    pl.seek_relative(-30.0, cx);
                                                });
                                            }),
                                    )
                                    .child(
                                        div()
                                            .id("osd-ts-fwd")
                                            .h(px(26.))
                                            .px(px(6.))
                                            .rounded(px(6.))
                                            .flex()
                                            .items_center()
                                            .cursor_pointer()
                                            .font_family(MONO_FONT)
                                            .text_size(px(10.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(p.text2)
                                            .hover(move |s| s.bg(p.hover).text_color(p.text))
                                            .child("+30s")
                                            .on_click(move |_, _, cx| {
                                                cx.stop_propagation();
                                                pl_fwd.update(cx, |pl, cx| {
                                                    pl.seek_relative(30.0, cx);
                                                });
                                            }),
                                    )
                                    // LIVE sync pill (status_live Emerald tint)
                                    .when(is_live, |d| {
                                        d.child(
                                            div()
                                                .id("osd-live-jump")
                                                .h(px(24.))
                                                .px(px(8.))
                                                .rounded_full()
                                                .bg(p.status_live.opacity(0.16))
                                                .border_1()
                                                .border_color(p.status_live.opacity(0.42))
                                                .hover(move |s| s.bg(p.status_live.opacity(0.26)))
                                                .cursor_pointer()
                                                .flex()
                                                .items_center()
                                                .gap(px(5.))
                                                .child(
                                                    div()
                                                        .size(px(6.))
                                                        .rounded_full()
                                                        .bg(p.status_live),
                                                )
                                                .child(
                                                    div()
                                                        .font_family(MONO_FONT)
                                                        .text_size(px(10.))
                                                        .font_weight(FontWeight::BOLD)
                                                        .text_color(p.status_live)
                                                        .child(translate("LIVE").to_string()),
                                                )
                                                .on_click(move |_, _, cx| {
                                                    cx.stop_propagation();
                                                    pl_live.update(cx, |pl, cx| pl.jump_to_live(cx));
                                                }),
                                        )
                                    })
                                    // Volume Group: Mute icon + 4px slim slider with Cyan circular thumb + % mono label
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.))
                                            .ml(px(2.))
                                            .child(
                                                div()
                                                    .id("osd-mute")
                                                    .flex()
                                                    .flex_none()
                                                    .items_center()
                                                    .justify_center()
                                                    .size(px(28.))
                                                    .rounded(px(6.))
                                                    .cursor_pointer()
                                                    .hover(move |s| s.bg(p.hover))
                                                    .child(
                                                        icon(if muted || volume <= 0.0 {
                                                            "volume-x"
                                                        } else {
                                                            "volume-2"
                                                        })
                                                        .size(px(15.))
                                                        .text_color(if muted || volume <= 0.0 {
                                                            p.status_rec
                                                        } else {
                                                            p.text
                                                        }),
                                                    )
                                                    .on_click(move |_, _, cx| {
                                                        cx.stop_propagation();
                                                        pl_mute.update(cx, |pl, cx| {
                                                            pl.toggle_mute_with_feedback(cx);
                                                        });
                                                    }),
                                            )
                                            // 4px slim interactive volume track with Cyan thumb
                                            .child(
                                                div()
                                                    .relative()
                                                    .w(px(76.))
                                                    .h(px(18.))
                                                    .flex()
                                                    .items_center()
                                                    .cursor_pointer()
                                                    .child(
                                                        div()
                                                            .h(px(4.))
                                                            .w_full()
                                                            .rounded_full()
                                                            .bg(p.bg)
                                                            .overflow_hidden()
                                                            .child(
                                                                div()
                                                                    .h_full()
                                                                    .w(relative(vol_frac))
                                                                    .bg(p.accent),
                                                            ),
                                                    )
                                                    // Cyan circular thumb
                                                    .child(
                                                        div()
                                                            .absolute()
                                                            .left(px((vol_frac * 66.0).clamp(0.0, 66.0)))
                                                            .size(px(10.))
                                                            .rounded_full()
                                                            .bg(p.accent)
                                                            .border_1()
                                                            .border_color(white()),
                                                    )
                                                    // 10-step clickable overlay segments (10%..100%)
                                                    .child(
                                                        div()
                                                            .absolute()
                                                            .inset_0()
                                                            .flex()
                                                            .children((1..=10).map(|step| {
                                                                let target_vol = (step * 10) as f64;
                                                                let pl_v = pl_vol.clone();
                                                                div()
                                                                    .id(SharedString::from(format!(
                                                                        "osd-vol-{step}"
                                                                    )))
                                                                    .flex_1()
                                                                    .h_full()
                                                                    .cursor_pointer()
                                                                    .on_click(move |_, _, cx| {
                                                                        cx.stop_propagation();
                                                                        pl_v.update(cx, |pl, cx| {
                                                                            pl.set_volume(
                                                                                target_vol,
                                                                            );
                                                                            cx.notify();
                                                                        });
                                                                    })
                                                            })),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .w(px(34.))
                                                    .font_family(MONO_FONT)
                                                    .text_size(px(10.5))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(p.text2)
                                                    .child(format!("{volume:.0}%")),
                                            ),
                                    ),
                            )
                            // Right Controls: Aspect, Quality, Audio, Sub, Fav, Reload, REC, Shot, Rot, Ext, PiP, Fullscreen
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.))
                                    .flex_none()
                                    // Aspect ratio mono pill
                                    .child(
                                        div()
                                            .id("osd-aspect")
                                            .h(px(26.))
                                            .px(px(7.))
                                            .rounded(px(6.))
                                            .bg(p.surface2)
                                            .border_1()
                                            .border_color(p.border)
                                            .hover(move |s| {
                                                s.bg(p.hover).border_color(p.border_strong)
                                            })
                                            .cursor_pointer()
                                            .flex()
                                            .items_center()
                                            .font_family(MONO_FONT)
                                            .text_size(px(10.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(p.text2)
                                            .child(aspect_short)
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                cx.stop_propagation();
                                                let next = aspect::next_mode(&cur_aspect);
                                                store::update_settings(|s| {
                                                    s.aspect_mode = next.into();
                                                });
                                                toast(
                                                    cx,
                                                    format!(
                                                        "{}: {}",
                                                        translate("Aspect ratio"),
                                                        translate(aspect::label(next))
                                                    ),
                                                );
                                                this.video_surface.update(cx, |_, cx| cx.notify());
                                                this.player.update(cx, |pl, cx| {
                                                    pl.sync_aspect_mode(cx);
                                                    cx.notify();
                                                });
                                                cx.notify();
                                            })),
                                    )
                                    // Quality pill (e.g. 1080p60)
                                    .when_some(quality_pill_text, |d, qtxt| {
                                        let qcol = if quality_is_4k {
                                            p.accent_4k
                                        } else {
                                            p.accent
                                        };
                                        d.child(
                                            div()
                                                .id("osd-qual")
                                                .h(px(26.))
                                                .px(px(7.))
                                                .rounded(px(6.))
                                                .bg(qcol.opacity(0.14))
                                                .border_1()
                                                .border_color(qcol.opacity(0.35))
                                                .hover(move |s| s.bg(qcol.opacity(0.22)))
                                                .cursor_pointer()
                                                .flex()
                                                .items_center()
                                                .font_family(MONO_FONT)
                                                .text_size(px(10.5))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(qcol)
                                                .child(qtxt)
                                                .on_click(move |_, _, cx| {
                                                    cx.stop_propagation();
                                                    pl_qual.update(cx, |pl, cx| {
                                                        pl.cycle_video_quality(cx);
                                                    });
                                                }),
                                        )
                                    })
                                    .when(audio_track_count > 1, |d| {
                                        d.child(osd_btn(
                                            "osd-audio",
                                            "audio-lines",
                                            p,
                                            move |_, _, cx| {
                                                pl_aud.update(cx, |pl, cx| {
                                                    pl.cycle_audio_track(cx);
                                                });
                                            },
                                        ))
                                    })
                                    .when(sub_track_count > 0, |d| {
                                        d.child(osd_btn("osd-sub", "captions", p, move |_, _, cx| {
                                            pl_sub.update(cx, |pl, cx| pl.cycle_subtitles(cx));
                                        }))
                                    })
                                    .when_some(active_channel_key, |d, fav_key| {
                                        d.child(
                                            div()
                                                .id("osd-fav")
                                                .flex()
                                                .flex_none()
                                                .items_center()
                                                .justify_center()
                                                .size(px(28.))
                                                .rounded(px(6.))
                                                .cursor_pointer()
                                                .hover(move |s| s.bg(p.hover))
                                                .child(
                                                    icon(if active_fav {
                                                        "star-fill"
                                                    } else {
                                                        "star"
                                                    })
                                                    .size(px(14.))
                                                    .text_color(if active_fav {
                                                        p.accent_4k
                                                    } else {
                                                        p.text2
                                                    }),
                                                )
                                                .on_click(cx.listener(move |_, _, _, cx| {
                                                    cx.stop_propagation();
                                                    let _ = crate::iptv::store::toggle_favorite(
                                                        &fav_key,
                                                    );
                                                    crate::ui::app::notify_catalog_changed(cx);
                                                    cx.notify();
                                                })),
                                        )
                                    })
                                    .child(osd_btn("osd-reload", "refresh-cw", p, move |_, _, cx| {
                                        pl_reload.update(cx, |pl, cx| pl.reload(cx));
                                    }))
                                    // REC button with red dot
                                    .child(
                                        div()
                                            .id("osd-rec")
                                            .h(px(26.))
                                            .px(px(8.))
                                            .rounded(px(6.))
                                            .bg(if is_recording {
                                                p.status_rec.opacity(0.24)
                                            } else {
                                                p.surface2
                                            })
                                            .border_1()
                                            .border_color(if is_recording {
                                                p.status_rec.opacity(0.60)
                                            } else {
                                                p.border
                                            })
                                            .hover(move |s| {
                                                s.bg(p.status_rec.opacity(0.22))
                                                    .border_color(p.status_rec.opacity(0.50))
                                            })
                                            .cursor_pointer()
                                            .flex()
                                            .items_center()
                                            .gap(px(5.))
                                            .child(div().size(px(7.)).rounded_full().bg(p.status_rec))
                                            .child(
                                                div()
                                                    .font_family(MONO_FONT)
                                                    .text_size(px(10.))
                                                    .font_weight(FontWeight::BOLD)
                                                    .text_color(if is_recording {
                                                        white()
                                                    } else {
                                                        p.text
                                                    })
                                                    .child("REC"),
                                            )
                                            .on_click(move |_, _, cx| {
                                                cx.stop_propagation();
                                                pl_rec
                                                    .update(cx, |pl, cx| pl.toggle_recording(cx));
                                            }),
                                    )
                                    .child(osd_btn("osd-shot", "camera", p, move |_, _, cx| {
                                        pl_shot.update(cx, |pl, cx| pl.screenshot(cx));
                                    }))
                                    .child(osd_btn("osd-rot", "rotate-cw", p, move |_, _, cx| {
                                        pl_rot.update(cx, |pl, cx| {
                                            pl.cycle_rotation();
                                            cx.notify();
                                        });
                                    }))
                                    .child(osd_btn(
                                        "osd-external",
                                        "external-link",
                                        p,
                                        move |_, _, cx| match crate::external::launch_external(
                                            &ext_url, &ext_title,
                                        ) {
                                            Ok(name) => toast(cx, tf!("Opened in {0}", name)),
                                            Err(e) => {
                                                toast(cx, tf!("External player error: {0}", e))
                                            }
                                        },
                                    ))
                                    .child(osd_btn(
                                        "osd-pip",
                                        "picture-in-picture",
                                        p,
                                        |_, _, cx| {
                                            crate::ui::pip::toggle(cx);
                                        },
                                    ))
                                    .child(osd_btn(
                                        "osd-fs",
                                        if ui.fullscreen {
                                            "minimize"
                                        } else {
                                            "maximize"
                                        },
                                        p,
                                        |_, window, cx| {
                                            crate::ui::app::toggle_fullscreen(window, cx);
                                        },
                                    )),
                            ),
                    );

            root = root.child(
                div()
                    .absolute()
                    .left(px(12.))
                    .right(px(12.))
                    .bottom(px(12.))
                    .flex()
                    .justify_center()
                    .child(hud_card),
            );
        }

        root
    }
}

fn stats_kv(label: &'static str, value: String, p: Pal) -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.))
        .child(div().text_color(p.text3).flex_none().child(label))
        .child(div().text_color(p.text).truncate().child(value))
}

fn aspect_short_label(mode: &str) -> &'static str {
    match mode {
        "auto" => "AUTO",
        "fill" => "FILL",
        "stretch" => "FULL",
        "21:9" => "21:9",
        "18:9" => "18:9",
        "32:9" => "32:9",
        _ => "16:9",
    }
}

fn osd_btn(
    id: &'static str,
    icon_name: &'static str,
    p: Pal,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(28.))
        .rounded(p.layout.btn_radius)
        .cursor_pointer()
        .hover(move |s| s.bg(p.hover))
        .child(icon(icon_name).size(px(14.)).text_color(p.text))
        .on_click(move |ev, window, cx| {
            cx.stop_propagation();
            on_click(ev, window, cx);
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn test_poke_throttle_skips_redundant_repaints_within_150ms() {
        let t0 = Instant::now();
        assert!(!should_notify_on_mouse_move(
            true,
            t0,
            t0 + Duration::from_millis(50)
        ));
        assert!(should_notify_on_mouse_move(
            true,
            t0,
            t0 + Duration::from_millis(160)
        ));
        assert!(should_notify_on_mouse_move(
            false,
            t0,
            t0 + Duration::from_millis(10)
        ));
    }
}

