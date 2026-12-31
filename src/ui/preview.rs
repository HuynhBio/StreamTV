//! Standalone channel preview window with its own independent `libmpv` (`Player`) instance,
//! completely isolated from the main player (never interrupts, mutes, or overwrites the main stream).
use crate::i18n::{t, tf};
use crate::iptv::iptvorg::{self, IptvOrgChannel};
use crate::iptv::merge::SourceMode;
use crate::player::controller::{Player, StreamHeaders, StreamTarget, player as main_player};
use crate::player::view::PlayerView;
use crate::ui::*;

#[derive(Default)]
struct PreviewWindow(Option<(AnyWindowHandle, Entity<PreviewView>)>);
impl Global for PreviewWindow {}

pub fn handle(cx: &App) -> Option<AnyWindowHandle> {
    cx.try_global::<PreviewWindow>()
        .and_then(|p| p.0.as_ref().map(|(h, _)| *h))
}

pub fn window_closed(id: WindowId, cx: &mut App) {
    let matching = cx
        .try_global::<PreviewWindow>()
        .and_then(|p| p.0.as_ref().cloned())
        .filter(|(h, _)| h.window_id() == id);
    if let Some((_, pv)) = matching {
        cx.set_global(PreviewWindow(None));
        let pl = pv.read(cx).player.clone();
        pl.update(cx, |p, cx| p.stop(cx));
    }
}

pub fn close(window: &mut Window, cx: &mut App) {
    let id = window.window_handle().window_id();
    window_closed(id, cx);
    window.remove_window();
}

/// Opens (or reuses) the standalone Preview window to play `channel` independently of the main player.
pub fn open_iptvorg(channel: IptvOrgChannel, add_mode: SourceMode, cx: &mut App) {
    if channel.streams.is_empty() {
        return;
    }

    // Reuse an already-open preview window so multiple previews don't pile up
    if let Some((h, pv)) = cx
        .try_global::<PreviewWindow>()
        .and_then(|p| p.0.as_ref().cloned())
    {
        let alive = h
            .update(cx, |_, window, cx| {
                pv.update(cx, |this, cx| {
                    this.load_channel(channel.clone(), add_mode, cx);
                });
                window.activate_window();
            })
            .is_ok();
        if alive {
            return;
        }
        cx.set_global(PreviewWindow(None));
    }

    let sz = size(px(760.), px(474.));
    let display_id = crate::ui::pip::main_display_id(cx);
    let bounds = Bounds::centered(display_id, sz, cx);
    let opts = WindowOptions {
        app_id: Some("streamtv-preview".into()),
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        display_id,
        titlebar: Some(TitlebarOptions {
            title: Some(format!("{} — StreamTV", channel.name).into()),
            appears_transparent: true,
            ..Default::default()
        }),
        kind: WindowKind::Normal,
        is_resizable: true,
        is_minimizable: true,
        focus: true,
        window_decorations: Some(WindowDecorations::Client),
        window_min_size: Some(size(px(420.), px(280.))),
        inactive_frame_interval: None,
        low_power_frame_interval: None,
        ..Default::default()
    };

    let ch_init = channel.clone();
    let res = cx.open_window(opts, |window, cx| {
        apply_theme(Some(window), cx);
        cx.new(|cx| PreviewView::new(ch_init, add_mode, window, cx))
    });

    match res {
        Ok(h) => {
            if let Ok(pv) = h.entity(cx) {
                cx.set_global(PreviewWindow(Some((*h, pv))));
                app_icon::apply(cx);
            }
        }
        Err(e) => toast(cx, e.to_string()),
    }
}

fn stream_target_for(ch: &IptvOrgChannel, stream_idx: usize) -> Option<StreamTarget> {
    let st = ch.streams.get(stream_idx).or_else(|| ch.streams.first())?;
    Some(StreamTarget {
        id: format!("preview:{}", ch.id),
        title: ch.name.clone(),
        group: "IPTV-Org".into(),
        url: st.url.clone(),
        logo: ch.logo.clone(),
        headers: StreamHeaders {
            user_agent: st.user_agent.clone(),
            referrer: st.referrer.clone(),
            ..Default::default()
        },
        decryption_key: None,
        network_caching_ms: None,
        is_acestream: false,
    })
}

pub struct PreviewView {
    channel: IptvOrgChannel,
    stream_idx: usize,
    add_mode: SourceMode,
    saved: bool,
    player: Entity<Player>,
    view: Entity<PlayerView>,
    focus: FocusHandle,
    last_hud_sig: (bool, bool, i32, u32, u32, u32, bool),
    _player_sub: Subscription,
}

fn hud_sig(pl: &Player) -> (bool, bool, i32, u32, u32, u32, bool) {
    (
        pl.paused,
        pl.muted,
        pl.volume.round() as i32,
        pl.video_size.0.round().max(0.0) as u32,
        pl.video_size.1.round().max(0.0) as u32,
        pl.fps.round().max(0.0) as u32,
        pl.loading || pl.error.is_some(),
    )
}

impl PreviewView {
    fn new(
        channel: IptvOrgChannel,
        add_mode: SourceMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let pl = cx.new(Player::new_standalone);
        let view = cx.new(|cx| {
            let mut v = PlayerView::new(pl.clone(), cx);
            v.preview = true;
            v
        });
        let focus = cx.focus_handle();
        window.focus(&focus, cx);

        let init_sig = hud_sig(pl.read(cx));
        let _player_sub = cx.observe(&pl, |this: &mut PreviewView, pl, cx| {
            let sig = hud_sig(pl.read(cx));
            if sig != this.last_hud_sig {
                this.last_hud_sig = sig;
                cx.notify();
            }
        });

        let saved = iptvorg::saved_channel_ids().contains(&channel.id);
        let mut this = Self {
            channel,
            stream_idx: 0,
            add_mode,
            saved,
            player: pl,
            view,
            focus,
            last_hud_sig: init_sig,
            _player_sub,
        };
        this.play_current_stream(cx);
        this
    }

    fn load_channel(
        &mut self,
        channel: IptvOrgChannel,
        add_mode: SourceMode,
        cx: &mut Context<Self>,
    ) {
        self.saved = iptvorg::saved_channel_ids().contains(&channel.id);
        self.channel = channel;
        self.stream_idx = 0;
        self.add_mode = add_mode;
        self.play_current_stream(cx);
        cx.notify();
    }

    fn play_current_stream(&mut self, cx: &mut Context<Self>) {
        if let Some(target) = stream_target_for(&self.channel, self.stream_idx) {
            self.player.update(cx, |pl, cx| {
                pl.play_target(target, cx);
            });
        }
    }

    fn cycle_stream(&mut self, cx: &mut Context<Self>) {
        if self.channel.streams.len() <= 1 {
            return;
        }
        self.stream_idx = (self.stream_idx + 1) % self.channel.streams.len();
        self.play_current_stream(cx);
        cx.notify();
    }

    fn toggle_library(&mut self, cx: &mut Context<Self>) {
        let ch = self.channel.clone();
        let mode = self.add_mode;
        let name = ch.name.clone();
        let currently_saved = self.saved;
        cx.spawn(async move |this, cx| {
            let res = blocking(move || {
                if currently_saved {
                    iptvorg::remove_channel_from_library(&ch, mode)
                } else {
                    iptvorg::add_channel_to_library(&ch, mode)
                }
            })
            .await;
            let _ = this.update(cx, |pv, cx| match res {
                Ok(true) => {
                    pv.saved = !currently_saved;
                    let msg = if currently_saved {
                        tf!("Removed {0} from IPTV-Org playlist", name)
                    } else {
                        tf!("Added {0} to IPTV-Org playlist", name)
                    };
                    toast(cx, msg);
                    crate::ui::app::notify_catalog_changed(cx);
                    cx.notify();
                }
                Ok(false) => {
                    pv.saved = !currently_saved;
                    if !currently_saved {
                        toast(cx, tf!("{0} is already in your IPTV-Org playlist", name));
                    }
                    cx.notify();
                }
                Err(e) => {
                    let msg = if currently_saved {
                        tf!("Failed to remove channel: {0}", e)
                    } else {
                        tf!("Failed to add channel: {0}", e)
                    };
                    toast(cx, msg);
                }
            });
        })
        .detach();
    }

    fn close_self(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = window.window_handle().window_id();
        let is_this = cx
            .try_global::<PreviewWindow>()
            .and_then(|p| p.0.as_ref())
            .is_some_and(|(h, _)| h.window_id() == id);
        if is_this {
            cx.set_global(PreviewWindow(None));
        }
        self.player.update(cx, |p, cx| p.stop(cx));
        window.remove_window();
    }

    fn open_in_main_player(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(target) = stream_target_for(&self.channel, self.stream_idx) {
            main_player(cx).update(cx, |pl, cx| {
                pl.play_external_target(target, cx);
            });
            if let Some(main) = crate::ui::pip::main_window(cx) {
                let _ = main.update(cx, |_, w, cx| {
                    crate::ui::app::go_to(crate::ui::app::Route::Tv, w, cx);
                    crate::ui::app::restore_window(w);
                    w.activate_window();
                });
            }
            self.close_self(window, cx);
        }
    }

    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = ev.keystroke.key.as_str();
        if key.eq_ignore_ascii_case("escape") {
            self.close_self(window, cx);
            cx.stop_propagation();
            return;
        }
        if ev.is_held {
            return;
        }
        if key.eq_ignore_ascii_case("space") || key.eq_ignore_ascii_case("k") {
            self.player.update(cx, |pl, cx| pl.toggle_pause_with_feedback(cx));
            cx.stop_propagation();
        } else if key.eq_ignore_ascii_case("m") {
            self.player.update(cx, |pl, cx| pl.toggle_mute_with_feedback(cx));
            cx.stop_propagation();
        } else if key.eq_ignore_ascii_case("r") {
            self.player.update(cx, |pl, cx| pl.reload(cx));
            cx.stop_propagation();
        } else if key.eq_ignore_ascii_case("up") {
            self.player.update(cx, |pl, _| pl.set_volume(pl.volume + 5.0));
            cx.notify();
            cx.stop_propagation();
        } else if key.eq_ignore_ascii_case("down") {
            self.player.update(cx, |pl, _| pl.set_volume(pl.volume - 5.0));
            cx.notify();
            cx.stop_propagation();
        }
    }
}

impl Render for PreviewView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = pal(cx);
        let (paused, muted, volume, is_live, vsize, fps) = {
            let pl = self.player.read(cx);
            (
                pl.paused,
                pl.muted,
                pl.volume,
                pl.is_live(),
                pl.video_size,
                pl.fps,
            )
        };
        let stream_count = self.channel.streams.len();
        let stream_idx = self.stream_idx;
        let quality = self
            .channel
            .streams
            .get(stream_idx)
            .and_then(|s| s.quality.clone());
        let res_badge = if vsize.0 > 0.0 && vsize.1 > 0.0 {
            if fps > 0.0 {
                Some(format!("{}×{} · {:.0} fps", vsize.0 as u32, vsize.1 as u32, fps))
            } else {
                Some(format!("{}×{}", vsize.0 as u32, vsize.1 as u32))
            }
        } else {
            None
        };
        let saved = self.saved;

        let header_bar = div()
            .id("preview-titlebar")
            .h(px(40.))
            .w_full()
            .px(px(8.))
            .bg(p.surface)
            .border_b_1()
            .border_color(p.border)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.))
            .child(
                div()
                    .id("preview-drag")
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .window_control_area(WindowControlArea::Drag)
                    .when(is_live, |d| {
                        d.child(
                            div()
                                .size(px(7.))
                                .flex_none()
                                .rounded_full()
                                .bg(p.status_live),
                        )
                    })
                    .child(
                        div()
                            .px(px(6.))
                            .py(px(2.))
                            .rounded(px(4.))
                            .bg(p.accent.opacity(0.15))
                            .border_1()
                            .border_color(p.border_active)
                            .font_family(MONO_FONT)
                            .text_size(px(10.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.accent)
                            .flex_none()
                            .child(t("Preview").to_string()),
                    )
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.text)
                            .truncate()
                            .child(self.channel.name.clone()),
                    )
                    .when(!self.channel.country.is_empty(), |d| {
                        d.child(
                            div()
                                .px(px(5.))
                                .py(px(1.))
                                .rounded(px(4.))
                                .bg(p.surface2)
                                .border_1()
                                .border_color(p.border)
                                .font_family(MONO_FONT)
                                .text_size(px(10.))
                                .text_color(p.text2)
                                .flex_none()
                                .child(self.channel.country.clone()),
                        )
                    })
                    .when_some(quality, |d, q| {
                        let is_4k = q.contains("2160") || q.to_ascii_uppercase().contains("4K");
                        let qcol = if is_4k { p.accent_4k } else { p.accent };
                        d.child(
                            div()
                                .px(px(5.))
                                .py(px(1.))
                                .rounded(px(4.))
                                .bg(qcol.opacity(0.14))
                                .font_family(MONO_FONT)
                                .text_size(px(10.))
                                .text_color(qcol)
                                .flex_none()
                                .child(q),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .flex_none()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .id("prev-add-lib")
                            .h(px(28.))
                            .px(px(10.))
                            .rounded(px(6.))
                            .border_1()
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .when(saved, |d| {
                                d.bg(p.status_live.opacity(0.16))
                                    .border_color(p.status_live.opacity(0.45))
                                    .text_color(p.status_live)
                                    .hover(move |s| {
                                        s.bg(p.status_rec.opacity(0.18))
                                            .border_color(p.status_rec.opacity(0.50))
                                            .text_color(p.status_rec)
                                    })
                            })
                            .when(!saved, |d| {
                                d.bg(p.accent.opacity(0.14))
                                    .border_color(p.border_active)
                                    .hover(move |s| s.bg(p.accent.opacity(0.24)))
                                    .text_color(p.accent)
                            })
                            .child(icon(if saved { "check" } else { "plus" }).size(px(13.)).text_color(
                                if saved { p.status_live } else { p.accent },
                            ))
                            .child(t(if saved { "Added" } else { "Add" }).to_string())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.toggle_library(cx);
                            })),
                    )
                    .child(
                        div()
                            .id("prev-open-main")
                            .h(px(28.))
                            .px(px(10.))
                            .rounded(px(6.))
                            .bg(p.surface2)
                            .border_1()
                            .border_color(p.border)
                            .hover(move |s| s.bg(p.hover).border_color(p.border_strong))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.text)
                            .child(icon("tv").size(px(13.)).text_color(p.text2))
                            .child(t("Open in main player").to_string())
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_in_main_player(window, cx);
                            })),
                    )
                    .child(div().w(px(1.)).h(px(16.)).bg(p.border).mx(px(2.)))
                    .child(
                        icon_button("prev-max", "square", cx).on_click(|_, window, _| {
                            window.zoom_window();
                        }),
                    )
                    .child(
                        div()
                            .id("prev-close")
                            .group("prev-close-btn")
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(28.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .hover(move |s| s.bg(p.status_rec))
                            .child(
                                icon("x")
                                    .size(px(14.))
                                    .text_color(p.text2)
                                    .group_hover("prev-close-btn", |s| s.text_color(white())),
                            )
                            .on_click(|_, window, cx| {
                                close(window, cx);
                            }),
                    ),
            );

        #[cfg(any(target_os = "linux", target_os = "windows"))]
        let header = topbar_drag::wrap(header_bar, window, cx);
        #[cfg(not(any(target_os = "linux", target_os = "windows")))]
        let header = div().child(header_bar);

        let bottom_bar = div()
            .h(px(42.))
            .w_full()
            .px_3()
            .bg(p.surface)
            .border_t_1()
            .border_color(p.border)
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        icon_button(
                            "prev-play",
                            if paused { "play-fill" } else { "pause-fill" },
                            cx,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.player.update(cx, |pl, cx| pl.toggle_pause(cx));
                        })),
                    )
                    .child(
                        icon_button("prev-reload", "refresh-cw", cx).on_click(cx.listener(
                            |this, _, _, cx| {
                                this.player.update(cx, |pl, cx| pl.reload(cx));
                            },
                        )),
                    )
                    .when(stream_count > 1, |d| {
                        d.child(
                            div()
                                .id("prev-next-stream")
                                .ml_1()
                                .px_2p5()
                                .py_1()
                                .rounded_md()
                                .bg(p.chip)
                                .hover(move |s| s.bg(p.hover))
                                .cursor_pointer()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(p.text)
                                .child(tf!("Source {0}/{1}", stream_idx + 1, stream_count))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.cycle_stream(cx);
                                })),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .when_some(res_badge, |d, txt| {
                        d.child(
                            div()
                                .px(px(7.))
                                .py(px(2.))
                                .rounded(px(5.))
                                .bg(p.surface2)
                                .border_1()
                                .border_color(p.border)
                                .font_family(MONO_FONT)
                                .text_size(px(10.5))
                                .text_color(p.text2)
                                .child(txt),
                        )
                    })
                    .child(
                        icon_button(
                            "prev-mute",
                            if muted || volume <= 0.0 {
                                "volume-x"
                            } else {
                                "volume-2"
                            },
                            cx,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.player.update(cx, |pl, cx| pl.toggle_mute_with_feedback(cx));
                        })),
                    )
                    .child(
                        icon_button("prev-vol-down", "minus", cx).on_click(cx.listener(
                            |this, _, _, cx| {
                                this.player.update(cx, |pl, _| pl.set_volume(pl.volume - 10.0));
                                cx.notify();
                            },
                        )),
                    )
                    .child(
                        div()
                            .w(px(34.))
                            .text_center()
                            .text_xs()
                            .text_color(p.text2)
                            .child(format!("{volume:.0}%")),
                    )
                    .child(
                        icon_button("prev-vol-up", "plus", cx).on_click(cx.listener(
                            |this, _, _, cx| {
                                this.player.update(cx, |pl, _| pl.set_volume(pl.volume + 10.0));
                                cx.notify();
                            },
                        )),
                    ),
            );

        div()
            .id("preview-window")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .size_full()
            .font_family(UI_FONT)
            .bg(p.bg)
            .flex()
            .flex_col()
            .child(header)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .bg(black())
                    .child(self.view.clone()),
            )
            .child(bottom_bar)
    }
}

