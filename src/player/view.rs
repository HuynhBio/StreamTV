//! GPU video surface and IPTV OSD controls rendered directly over the `libmpv` frame.
use super::aspect;
use super::controller::{KeyboardFeedback, Player};
use crate::i18n::{t as translate, tf};
use crate::iptv::epg::{self, NowNext};
use crate::store;
use crate::ui::*;
use gpui_kit::*;
use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

pub struct PlayerView {
    pub player: Entity<Player>,
    pub pip: bool,
    pub preview: bool,
    pub mini_flag: Rc<Cell<bool>>,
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
        Self {
            player,
            pip: false,
            preview: false,
            mini_flag: Rc::new(Cell::new(false)),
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::perf::add(&crate::perf::VIEW_RENDERS, 1);
        if !self.pip && !self.preview && self.epg_refreshed_at.elapsed() >= Duration::from_secs(30)
        {
            let pl_ref = self.player.read(cx);
            if pl_ref.current.is_some() {
                self.refresh_epg(pl_ref);
            }
        }
        let pl = self.player.read(cx);
        let frame = pl.frame.clone();
        let mpv = pl.mpv();
        let vsize = pl.video_size;
        let auto_trim = pl.auto_crop.trim;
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
        let active_channel = pl.active_channel.clone();
        let active_key = active_channel.as_ref().map(|c| c.channel_key.as_str());
        let cat_gen = crate::ui::app::catalog_generation();
        if self.fav_cache_key.as_deref() != active_key || self.fav_cache_gen != cat_gen {
            self.fav_cache_key = active_key.map(str::to_string);
            self.fav_cache_gen = cat_gen;
            self.active_fav = active_key
                .and_then(crate::iptv::store::find_channel_by_key)
                .is_some_and(|c| c.favorite);
        }
        let active_fav = self.active_fav;
        let channel_number = active_channel.as_ref().map(|c| c.number).filter(|&n| n > 0);
        let show_controls = self.show_controls(pl);

        let settings = store::settings_snapshot();
        let double_click_fullscreen = settings.double_click_fullscreen;
        let aspect_mode = aspect::Mode::parse(&settings.aspect_mode);
        let scale = window.scale_factor();
        let pip = self.pip;
        let preview = self.preview;
        let compact_chrome = pip || preview;
        let mini = !compact_chrome && self.mini_flag.get();
        let ui = *cx.global::<crate::ui::app::UiState>();
        let p = pal(cx);

        let surface = div()
            .absolute()
            .inset_0()
            .bg(black())
            .child(
                canvas(
                    move |bounds, _, _| {
                        if let Some(m) = &mpv {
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
                        if let Some(f) = frame {
                            let dims = f.size(0);
                            let fsize =
                                (i32::from(dims.width) as f32, i32::from(dims.height) as f32);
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
                            let image = Bounds::new(
                                bounds.origin + point(px(x), px(y)),
                                size(px(w), px(h)),
                            );
                            let s = window.scale_factor();
                            let snap = |b: Bounds<Pixels>| {
                                let x0 = (f32::from(b.origin.x) * s).round() / s;
                                let y0 = (f32::from(b.origin.y) * s).round() / s;
                                let x1 = ((f32::from(b.origin.x) + f32::from(b.size.width)) * s)
                                    .round()
                                    / s;
                                let y1 = ((f32::from(b.origin.y) + f32::from(b.size.height)) * s)
                                    .round()
                                    / s;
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
                            let _ = window.paint_image(clip, image, Corners::default(), f, 0, false);
                        }
                    },
                )
                .absolute()
                .size_full(),
            );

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
            .overflow_hidden()
            .bg(black())
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                this.hovering = *hovered;
                if *hovered {
                    this.poke(cx);
                }
                cx.notify();
            }))
            .on_mouse_move(cx.listener(|this, _, _, cx| {
                this.poke(cx);
                cx.notify();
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
                    .gap_3()
                    .px_8()
                    .child(logo(px(56.)))
                    .child(
                        div()
                            .text_xl()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(white())
                            .child("StreamTV"),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(hsla(0., 0., 1., 0.65))
                            .max_w(px(460.))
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
                            .mt_2()
                            .flex()
                            .items_center()
                            .gap_2()
                            .px_3()
                            .py_1()
                            .rounded_full()
                            .bg(hsla(0., 0., 1., 0.08))
                            .text_xs()
                            .text_color(if mpv_ok {
                                rgb(0x4ade80)
                            } else {
                                rgb(0xf87171)
                            })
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
                    .gap_2()
                    .child(spinner(cx))
                    .child(
                        div()
                            .px_3()
                            .py_1()
                            .rounded_full()
                            .bg(hsla(0., 0., 0., 0.65))
                            .text_xs()
                            .text_color(hsla(0., 0., 1., 0.9))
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
                    .bg(hsla(0., 0., 0., 0.72))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_3()
                    .px_6()
                    .child(icon("circle-alert").size_10().text_color(rgb(0xf87171)))
                    .child(
                        div()
                            .text_sm()
                            .text_color(white())
                            .max_w(px(460.))
                            .text_center()
                            .child(err),
                    )
                    .child(
                        div()
                            .id("retry-stream")
                            .px_4()
                            .py_1p5()
                            .rounded_full()
                            .bg(p.accent)
                            .text_color(white())
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .cursor_pointer()
                            .child(translate("Reload").to_string())
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                player_reload.update(cx, |pl, cx| pl.reload(cx));
                            }),
                    ),
            );
        }

        // Persistent recording indicator pill (visible even when OSD auto-hides)
        if is_recording {
            let rec_label = format!("REC {:02}:{:02}", rec_secs / 60, rec_secs % 60);
            let pl_stop_rec = self.player.clone();
            root = root.child(
                div()
                    .id("rec-pill")
                    .absolute()
                    .top_4()
                    .right_4()
                    .px_3()
                    .py_1()
                    .rounded_full()
                    .bg(rgb(0xdc2626))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .text_xs()
                    .font_weight(FontWeight::BOLD)
                    .text_color(white())
                    .child(div().size_2().rounded_full().bg(white()))
                    .child(rec_label)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        pl_stop_rec.update(cx, |p, cx| p.stop_recording(cx));
                    }),
            );
        }

        // Stream stats overlay (Shift+I)
        if show_stats
            && let Some(cur) = &current
        {
            root = root.child(
                div()
                    .absolute()
                    .top_4()
                    .left_4()
                    .p_3()
                    .rounded_lg()
                    .bg(hsla(0., 0., 0., 0.75))
                    .text_xs()
                    .text_color(white())
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(format!("{} — {}", cur.title, cur.group))
                    .child(format!(
                        "Video: {:.0}×{:.0} @ {:.2} fps{} | Aspect: {}",
                        vsize.0,
                        vsize.1,
                        fps,
                        if codec_summary.is_empty() {
                            String::new()
                        } else {
                            format!(" [{codec_summary}]")
                        },
                        aspect::label(&settings.aspect_mode)
                    ))
                    .when(stream_count > 0, |d| {
                        d.child(format!(
                            "Source: {}/{} {}",
                            active_stream_idx + 1,
                            stream_count,
                            source_name.as_deref().unwrap_or("")
                        ))
                    })
                    .child(format!(
                        "Volume: {:.0}%{} | hwdec: {} | deinterlace: {}",
                        volume,
                        if muted { " (muted)" } else { "" },
                        if settings.hwdec { "on" } else { "off" },
                        if settings.deinterlace { "on" } else { "off" },
                    )),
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
                    .top_6()
                    .left_0()
                    .right_0()
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .px_4()
                            .py_1p5()
                            .rounded_full()
                            .bg(hsla(0., 0., 0., 0.72))
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(white())
                            .child(label),
                    ),
            );
        }

        // Bottom IPTV OSD controls
        if show_controls
            && !compact_chrome
            && !mini
            && let Some(cur) = current
        {
            let now_next = self.now_next.clone();
            let now_ts = chrono::Utc::now().timestamp();
            let pl_play = self.player.clone();
            let pl_back = self.player.clone();
            let pl_fwd = self.player.clone();
            let pl_live = self.player.clone();
            let pl_reload = self.player.clone();
            let pl_stop = self.player.clone();
            let pl_mute = self.player.clone();
            let pl_rec = self.player.clone();
            let pl_qual = self.player.clone();
            let pl_aud = self.player.clone();
            let pl_sub = self.player.clone();
            let pl_rot = self.player.clone();
            let pl_shot = self.player.clone();
            let ext_url = cur.url.clone();
            let ext_title = cur.title.clone();
            let tech_meta = if vsize.0 > 0.0 && vsize.1 > 0.0 {
                let mut parts = vec![format!("{:.0}p", vsize.1)];
                if fps > 1.0 {
                    parts.push(format!("{fps:.0}fps"));
                }
                if !codec_summary.is_empty() {
                    parts.push(codec_summary.clone());
                }
                Some(parts.join(" · "))
            } else {
                None
            };

            root = root.child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .pt_10()
                    .pb_3()
                    .px_4()
                    .bg(linear_gradient(
                        180.,
                        linear_color_stop(hsla(0., 0., 0., 0.), 0.),
                        linear_color_stop(hsla(0., 0., 0., 0.88), 1.),
                    ))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .flex()
                    .flex_col()
                    .gap_2()
                    // EPG Now / Next strip on OSD
                    .when(now_next.now.is_some() || now_next.next.is_some(), |d| {
                        let now_p = now_next.now.clone();
                        let next_p = now_next.next.clone();
                        d.child(
                            div()
                                .px_3()
                                .py_2()
                                .rounded_lg()
                                .bg(hsla(0., 0., 0., 0.48))
                                .border_1()
                                .border_color(hsla(0., 0., 1., 0.12))
                                .flex()
                                .flex_col()
                                .gap_1()
                                .when_some(now_p, |box_d, np| {
                                    let prog = np.progress_at(now_ts);
                                    let t_range = format!(
                                        "{}–{}",
                                        crate::ui::pages::epg::format_hm(np.start_ts),
                                        crate::ui::pages::epg::format_hm(np.stop_ts)
                                    );
                                    box_d
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .justify_between()
                                                .gap_3()
                                                .child(
                                                    div()
                                                        .flex()
                                                        .items_center()
                                                        .gap_2()
                                                        .min_w_0()
                                                        .child(
                                                            div()
                                                                .text_xs()
                                                                .font_weight(FontWeight::BOLD)
                                                                .text_color(p.accent)
                                                                .child(translate("NOW").to_string()),
                                                        )
                                                        .child(
                                                            div()
                                                                .text_xs()
                                                                .font_weight(FontWeight::SEMIBOLD)
                                                                .text_color(white())
                                                                .truncate()
                                                                .child(np.title),
                                                        ),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .flex_none()
                                                        .text_color(hsla(0., 0., 1., 0.72))
                                                        .child(t_range),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .h(px(2.5))
                                                .w_full()
                                                .rounded_full()
                                                .bg(hsla(0., 0., 1., 0.18))
                                                .overflow_hidden()
                                                .child(
                                                    div()
                                                        .h_full()
                                                        .w(relative(prog))
                                                        .bg(p.accent),
                                                ),
                                        )
                                })
                                .when_some(next_p, |box_d, nx| {
                                    let start_s = crate::ui::pages::epg::format_hm(nx.start_ts);
                                    box_d.child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_2()
                                            .min_w_0()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(hsla(0., 0., 1., 0.6))
                                                    .child(format!(
                                                        "{} {}:",
                                                        translate("Next"),
                                                        start_s
                                                    )),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(hsla(0., 0., 1., 0.8))
                                                    .truncate()
                                                    .child(nx.title),
                                            ),
                                    )
                                }),
                        )
                    })
                    // Top OSD strip: mirror source selector pills + stream tech metadata
                    .when(stream_count > 1 || tech_meta.is_some(), |d| {
                        let pl_src = self.player.clone();
                        d.child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_1()
                                        .when(stream_count > 1, |row| {
                                            row.children((0..stream_count.min(8)).map(|idx| {
                                                let active = idx == active_stream_idx;
                                                let pl_s = pl_src.clone();
                                                let dot = stream_healths
                                                    .get(idx)
                                                    .copied()
                                                    .flatten()
                                                    .map(|st| match st {
                                                        crate::iptv::health::HealthStatus::Ok => {
                                                            rgb(0x22c55e)
                                                        }
                                                        crate::iptv::health::HealthStatus::Slow => {
                                                            rgb(0xeab308)
                                                        }
                                                        crate::iptv::health::HealthStatus::Dead => {
                                                            rgb(0xef4444)
                                                        }
                                                    });
                                                div()
                                                    .id(SharedString::from(format!("osd-src-{idx}")))
                                                    .px_2()
                                                    .py_0p5()
                                                    .rounded_md()
                                                    .cursor_pointer()
                                                    .flex()
                                                    .items_center()
                                                    .gap_1()
                                                    .text_xs()
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .when(active, |b| b.bg(p.accent).text_color(white()))
                                                    .when(!active, |b| {
                                                        b.bg(hsla(0., 0., 1., 0.14))
                                                            .text_color(hsla(0., 0., 1., 0.85))
                                                            .hover(|s| s.bg(hsla(0., 0., 1., 0.24)))
                                                    })
                                                    .when_some(dot, |b, col| {
                                                        b.child(
                                                            div()
                                                                .size(px(6.))
                                                                .rounded_full()
                                                                .bg(col),
                                                        )
                                                    })
                                                    .child(tf!("Source {0}", idx + 1))
                                                    .on_click(move |_, _, cx| {
                                                        cx.stop_propagation();
                                                        pl_s.update(cx, |pl, cx| {
                                                            pl.switch_stream(idx, cx);
                                                        });
                                                    })
                                            }))
                                        }),
                                )
                                .when_some(tech_meta, |row, meta| {
                                    row.child(
                                        div()
                                            .px_2()
                                            .py_0p5()
                                            .rounded_md()
                                            .bg(hsla(0., 0., 1., 0.12))
                                            .text_xs()
                                            .text_color(hsla(0., 0., 1., 0.85))
                                            .child(meta),
                                    )
                                }),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .min_w_0()
                                    .child(osd_btn(
                                        "osd-play",
                                        if paused { "play-fill" } else { "pause-fill" },
                                        move |_, _, cx| {
                                            pl_play.update(cx, |p, cx| p.toggle_pause(cx));
                                        },
                                    ))
                                    .child(
                                        div()
                                            .id("osd-ts-back")
                                            .px_1p5()
                                            .py_0p5()
                                            .rounded_md()
                                            .cursor_pointer()
                                            .text_xs()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(hsla(0., 0., 1., 0.85))
                                            .hover(|s| s.bg(hsla(0., 0., 1., 0.16)))
                                            .child("-30s")
                                            .on_click(move |_, _, cx| {
                                                cx.stop_propagation();
                                                pl_back.update(cx, |p, cx| p.seek_relative(-30.0, cx));
                                            }),
                                    )
                                    .child(
                                        div()
                                            .id("osd-ts-fwd")
                                            .px_1p5()
                                            .py_0p5()
                                            .rounded_md()
                                            .cursor_pointer()
                                            .text_xs()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(hsla(0., 0., 1., 0.85))
                                            .hover(|s| s.bg(hsla(0., 0., 1., 0.16)))
                                            .child("+30s")
                                            .on_click(move |_, _, cx| {
                                                cx.stop_propagation();
                                                pl_fwd.update(cx, |p, cx| p.seek_relative(30.0, cx));
                                            }),
                                    )
                                    .child(osd_btn("osd-reload", "refresh-cw", move |_, _, cx| {
                                        pl_reload.update(cx, |p, cx| p.reload(cx));
                                    }))
                                    .child(osd_btn("osd-stop", "square", move |_, _, cx| {
                                        pl_stop.update(cx, |p, cx| p.stop(cx));
                                    }))
                                    .child(osd_btn(
                                        "osd-mute",
                                        if muted || volume <= 0.0 {
                                            "volume-x"
                                        } else {
                                            "volume-2"
                                        },
                                        move |_, _, cx| {
                                            pl_mute
                                                .update(cx, |p, cx| p.toggle_mute_with_feedback(cx));
                                        },
                                    ))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(hsla(0., 0., 1., 0.85))
                                            .w(px(36.))
                                            .child(format!("{volume:.0}%")),
                                    )
                                    .when(is_live, |d| {
                                        d.child(
                                            div()
                                                .id("osd-live-jump")
                                                .px_2()
                                                .py_0p5()
                                                .rounded_sm()
                                                .bg(rgb(0xef4444))
                                                .cursor_pointer()
                                                .text_xs()
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(white())
                                                .child(translate("LIVE").to_string())
                                                .on_click(move |_, _, cx| {
                                                    cx.stop_propagation();
                                                    pl_live.update(cx, |p, cx| p.jump_to_live(cx));
                                                }),
                                        )
                                    })
                                    .when_some(cur.logo.clone(), |d, logo_url| {
                                        let cache = cx
                                            .try_global::<crate::ui::image_cache::Images>()
                                            .map(|i| i.0.clone());
                                        let logo_el = div().size(px(24.)).flex_none().child(
                                            img(SharedString::from(logo_url))
                                                .size(px(24.))
                                                .rounded_sm()
                                                .object_fit(ObjectFit::Contain),
                                        );
                                        if let Some(cache) = cache {
                                            d.child(logo_el.image_cache(cache))
                                        } else {
                                            d.child(logo_el)
                                        }
                                    })
                                    .when_some(channel_number, |d, num| {
                                        d.child(
                                            div()
                                                .px_1p5()
                                                .py_0p5()
                                                .rounded_sm()
                                                .bg(hsla(0., 0., 1., 0.16))
                                                .text_xs()
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(white())
                                                .child(format!("#{num}")),
                                        )
                                    })
                                    .child(
                                        div()
                                            .ml_1()
                                            .text_sm()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(white())
                                            .truncate()
                                            .child(cur.title),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(hsla(0., 0., 1., 0.65))
                                            .truncate()
                                            .child(cur.group),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .when_some(active_channel.clone(), |d, ch| {
                                        let fav_key = ch.channel_key.clone();
                                        d.child(
                                            div()
                                                .id("osd-fav")
                                                .flex()
                                                .flex_none()
                                                .items_center()
                                                .justify_center()
                                                .size_8()
                                                .rounded_full()
                                                .cursor_pointer()
                                                .hover(|s| s.bg(hsla(0., 0., 1., 0.16)))
                                                .child(
                                                    icon(if active_fav {
                                                        "star-fill"
                                                    } else {
                                                        "star"
                                                    })
                                                    .size_4()
                                                    .text_color(if active_fav {
                                                        rgb(0xfacc15)
                                                    } else {
                                                        rgb(0xffffff)
                                                    }),
                                                )
                                                .on_click(move |_, _, cx| {
                                                    cx.stop_propagation();
                                                    let _ =
                                                        crate::iptv::store::toggle_favorite(&fav_key);
                                                    crate::ui::app::notify_catalog_changed(cx);
                                                    cx.refresh_windows();
                                                }),
                                        )
                                    })
                                    .child(
                                        div()
                                            .id("osd-epg")
                                            .flex()
                                            .flex_none()
                                            .items_center()
                                            .justify_center()
                                            .size_8()
                                            .rounded_full()
                                            .cursor_pointer()
                                            .when(ui.epg_panel_open, |d| {
                                                d.bg(hsla(0., 0., 1., 0.18))
                                            })
                                            .hover(|s| s.bg(hsla(0., 0., 1., 0.16)))
                                            .child(
                                                icon("calendar").size_4().text_color(
                                                    if ui.epg_panel_open {
                                                        p.accent
                                                    } else {
                                                        rgb(0xffffff).into()
                                                    },
                                                ),
                                            )
                                            .on_click(|_, _, cx| {
                                                cx.stop_propagation();
                                                crate::ui::app::toggle_epg_panel(cx);
                                            }),
                                    )
                                    .child(
                                        div()
                                            .id("osd-rec")
                                            .flex()
                                            .flex_none()
                                            .items_center()
                                            .justify_center()
                                            .size_8()
                                            .rounded_full()
                                            .cursor_pointer()
                                            .when(is_recording, |d| d.bg(rgb(0xdc2626)))
                                            .hover(|s| s.bg(hsla(0., 0., 1., 0.16)))
                                            .child(
                                                icon("circle-dot").size_4().text_color(
                                                    if is_recording {
                                                        rgb(0xffffff)
                                                    } else {
                                                        rgb(0xf87171)
                                                    },
                                                ),
                                            )
                                            .on_click(move |_, _, cx| {
                                                cx.stop_propagation();
                                                pl_rec.update(cx, |p, cx| p.toggle_recording(cx));
                                            }),
                                    )
                                    .when(video_track_count > 1, |d| {
                                        d.child(osd_btn(
                                            "osd-qual",
                                            "sliders-horizontal",
                                            move |_, _, cx| {
                                                pl_qual.update(cx, |p, cx| {
                                                    p.cycle_video_quality(cx);
                                                });
                                            },
                                        ))
                                    })
                                    .when(audio_track_count > 1, |d| {
                                        d.child(osd_btn(
                                            "osd-audio",
                                            "audio-lines",
                                            move |_, _, cx| {
                                                pl_aud.update(cx, |p, cx| p.cycle_audio_track(cx));
                                            },
                                        ))
                                    })
                                    .when(sub_track_count > 0, |d| {
                                        d.child(osd_btn("osd-sub", "captions", move |_, _, cx| {
                                            pl_sub.update(cx, |p, cx| p.cycle_subtitles(cx));
                                        }))
                                    })
                                    .child(osd_btn("osd-rot", "rotate-cw", move |_, _, cx| {
                                        pl_rot.update(cx, |p, cx| {
                                            p.cycle_rotation();
                                            cx.notify();
                                        });
                                    }))
                                    .child(osd_btn("osd-shot", "camera", move |_, _, cx| {
                                        pl_shot.update(cx, |p, cx| p.screenshot(cx));
                                    }))
                                    .child(osd_btn(
                                        "osd-external",
                                        "external-link",
                                        move |_, _, cx| match crate::external::launch_external(
                                            &ext_url, &ext_title,
                                        ) {
                                            Ok(name) => toast(cx, tf!("Opened in {0}", name)),
                                            Err(e) => {
                                                toast(cx, tf!("External player error: {0}", e))
                                            }
                                        },
                                    ))
                                    .child(osd_btn("osd-compact", "panel-left", |_, _, cx| {
                                        crate::ui::app::toggle_compact(cx);
                                    }))
                                    .child(osd_btn("osd-pip", "picture-in-picture", |_, _, cx| {
                                        crate::ui::pip::toggle(cx);
                                    }))
                                    .child(osd_btn(
                                        "osd-fs",
                                        if ui.fullscreen {
                                            "minimize"
                                        } else {
                                            "maximize"
                                        },
                                        |_, window, cx| {
                                            crate::ui::app::toggle_fullscreen(window, cx);
                                        },
                                    )),
                            ),
                    ),
            );
        }

        root
    }
}

fn osd_btn(
    id: &'static str,
    icon_name: &'static str,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size_8()
        .rounded_full()
        .cursor_pointer()
        .hover(|s| s.bg(hsla(0., 0., 1., 0.16)))
        .child(icon(icon_name).size_4().text_color(white()))
        .on_click(move |ev, window, cx| {
            cx.stop_propagation();
            on_click(ev, window, cx);
        })
}

