//! GPU video surface and IPTV OSD controls rendered directly over the `libmpv` frame.
use super::aspect;
use super::controller::{KeyboardFeedback, Player};
use crate::i18n::{t as translate, tf};
use crate::store;
use crate::ui::*;
use gpui_kit::*;
use std::time::{Duration, Instant};

pub struct PlayerView {
    pub player: Entity<Player>,
    pub pip: bool,
    hovering: bool,
    last_activity: Instant,
    hide_task: Option<Task<()>>,
    _sub: Subscription,
}

impl PlayerView {
    pub fn new(player: Entity<Player>, cx: &mut Context<Self>) -> Self {
        let sub = cx.observe(&player, |_, _, cx| cx.notify());
        Self {
            player,
            pip: false,
            hovering: false,
            last_activity: Instant::now(),
            hide_task: None,
            _sub: sub,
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
        self.hovering && self.last_activity.elapsed() < Duration::from_millis(hide_ms)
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
        let show_stats = pl.show_stats;
        let feedback = pl.feedback();
        let show_controls = self.show_controls(pl);

        let settings = store::settings_snapshot();
        let double_click_fullscreen = settings.double_click_fullscreen;
        let aspect_mode = aspect::Mode::parse(&settings.aspect_mode);
        let scale = window.scale_factor();
        let pip = self.pip;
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
                                let k = (aw / vw).min(ah / vh).min(1.0).max(0.25);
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
            .id(if pip { "player-pip" } else { "player-main" })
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
            .when(settings.video_wheel_volume || pip, |d| {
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
                        crate::ui::pip::begin_window_move(window);
                        return;
                    }
                    if ev.click_count == 2 && double_click_fullscreen {
                        crate::ui::app::toggle_fullscreen(window, cx);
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

        // Loading / buffering spinner
        if loading || buffering {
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
                            .text_xs()
                            .text_color(hsla(0., 0., 1., 0.8))
                            .child(
                                translate(if loading {
                                    "Connecting…"
                                } else {
                                    "Buffering…"
                                })
                                .to_string(),
                            ),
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
                        "Video: {:.0}×{:.0} @ {:.2} fps | Aspect: {}",
                        vsize.0,
                        vsize.1,
                        fps,
                        aspect::label(&settings.aspect_mode)
                    ))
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
            && !pip
            && let Some(cur) = current
        {
            let pl_play = self.player.clone();
            let pl_reload = self.player.clone();
            let pl_stop = self.player.clone();
            let pl_mute = self.player.clone();
            let pl_shot = self.player.clone();
            let ext_url = cur.url.clone();
            let ext_title = cur.title.clone();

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
                        linear_color_stop(hsla(0., 0., 0., 0.85), 1.),
                    ))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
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
                                                .px_2()
                                                .py_0p5()
                                                .rounded_sm()
                                                .bg(rgb(0xef4444))
                                                .text_xs()
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(white())
                                                .child(translate("LIVE").to_string()),
                                        )
                                    })
                                    .child(
                                        div()
                                            .ml_1()
                                            .text_sm()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(white())
                                            .truncate()
                                            .child(cur.title),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1()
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
                                    .child(osd_btn("osd-pip", "picture-in-picture", |_, _, cx| {
                                        crate::ui::pip::open(cx);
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

