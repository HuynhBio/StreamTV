//! StreamTV desktop shell: custom titlebar, left/right virtualized TV sidebar,
//! M3U Manager, Settings, compact/frameless mode, always-on-top, numeric 0-9 zapping, and shortcuts.
use super::pages::epg::EpgPage;
use super::pages::epg_panel::TvEpgPanel;
use super::pages::settings::SettingsPage;
use super::pages::sources::SourcesPage;
use super::pages::tv::TvSidebar;
use super::*;
use crate::i18n::{t, tf};
use crate::iptv::store::{self as iptv_store, ChannelRecord};
use crate::player::aspect;
use crate::player::controller::{KeyboardFeedback, player};
use crate::player::view::PlayerView;
use crate::shortcuts::{self, Action};
use crate::store;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

static CATALOG_GEN: AtomicU64 = AtomicU64::new(1);

pub fn catalog_generation() -> u64 {
    CATALOG_GEN.load(Ordering::Relaxed)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    Tv,
    Epg,
    Sources,
    Settings,
}

#[derive(Clone, Copy, Default)]
pub struct UiState {
    pub fullscreen: bool,
    pub compact: bool,
    pub always_on_top: bool,
    pub sidebar_open: bool,
    pub epg_panel_open: bool,
}
impl Global for UiState {}

pub fn toggle_epg_panel(cx: &mut App) {
    let next = {
        let ui = cx.default_global::<UiState>();
        ui.epg_panel_open = !ui.epg_panel_open;
        ui.epg_panel_open
    };
    store::update_settings(|s| s.show_epg_panel = next);
    cx.defer(move |cx| {
        if let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) {
            app.update(cx, |a, cx| {
                if next {
                    if a.route != Route::Tv {
                        a.route = Route::Tv;
                    }
                    a.epg_panel.read(cx).scroll_to_live();
                }
                cx.notify();
            });
        }
    });
}

pub struct AppHandle(pub WeakEntity<AppView>);
impl Global for AppHandle {}

pub fn go_to(route: Route, window: &mut Window, cx: &mut App) {
    if let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) {
        app.update(cx, |a, cx| a.go(route, window, cx));
    }
}

pub fn notify_catalog_changed(cx: &mut App) {
    CATALOG_GEN.fetch_add(1, Ordering::Relaxed);
    cx.defer(|cx| {
        let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) else {
            return;
        };
        let (tv_sidebar, epg_panel, epg_page, sources_page) = {
            let a = app.read(cx);
            (
                a.tv_sidebar.clone(),
                a.epg_panel.clone(),
                a.epg_page.clone(),
                a.sources_page.clone(),
            )
        };
        tv_sidebar.update(cx, |sb, cx| sb.reload(cx));
        epg_panel.update(cx, |ep, cx| ep.reload(cx));
        if let Some(ep) = epg_page {
            ep.update(cx, |p, cx| p.reload(cx));
        }
        if let Some(sp) = sources_page {
            sp.update(cx, |p, cx| p.reload(cx));
        }
        app.update(cx, |_, cx| cx.notify());
    });
}

pub fn play_channel_with_history(ch: ChannelRecord, cx: &mut App) {
    let prev_key = player(cx)
        .read(cx)
        .active_channel
        .as_ref()
        .map(|c| c.channel_key.clone());
    let key = ch.channel_key.clone();
    store::kv_set("last_channel_key", &key);
    player(cx).update(cx, |pl, cx| pl.play_channel(ch, None, cx));
    cx.defer(move |cx| {
        if let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) {
            app.update(cx, |a, cx| {
                if let Some(prev) = prev_key
                    && prev != key
                {
                    a.previous_channel_key = Some(prev);
                }
                a.tv_sidebar.read(cx).scroll_to_channel(&key);
                cx.notify();
            });
        }
    });
}

pub fn step_channel(delta: isize, cx: &mut App) {
    let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) else {
        return;
    };
    let channels: Vec<ChannelRecord> = app.read(cx).tv_sidebar.read(cx).channels().to_vec();
    if channels.is_empty() {
        return;
    }
    let active_key = {
        let pl = player(cx).read(cx);
        pl.active_channel
            .as_ref()
            .map(|c| c.channel_key.clone())
            .or_else(|| pl.current.as_ref().map(|c| c.id.clone()))
    };
    let cur_idx = active_key
        .as_deref()
        .and_then(|k| channels.iter().position(|c| c.channel_key == k));
    let len = channels.len() as isize;
    let next_idx = match cur_idx {
        Some(i) => ((i as isize + delta).rem_euclid(len)) as usize,
        None => 0,
    };
    play_channel_with_history(channels[next_idx].clone(), cx);
}

pub fn switch_previous_channel(cx: &mut App) {
    let Some(prev_key) = cx
        .try_global::<AppHandle>()
        .and_then(|h| h.0.upgrade())
        .and_then(|app| app.read(cx).previous_channel_key.clone())
    else {
        return;
    };
    if let Some(ch) = iptv_store::find_channel_by_key(&prev_key) {
        play_channel_with_history(ch, cx);
    }
}

pub fn toggle_fullscreen(window: &mut Window, cx: &mut App) {
    window.toggle_fullscreen();
    let fs = window.is_fullscreen();
    cx.default_global::<UiState>().fullscreen = fs;
    cx.defer(|cx| {
        if let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) {
            app.update(cx, |_, cx| cx.notify());
        }
    });
}

pub fn toggle_compact(cx: &mut App) {
    let next = {
        let ui = cx.default_global::<UiState>();
        ui.compact = !ui.compact;
        ui.compact
    };
    toast(
        cx,
        t(if next {
            "Compact mode enabled (press T or Esc to exit)"
        } else {
            "Compact mode disabled"
        }),
    );
    cx.defer(move |cx| {
        if let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) {
            app.update(cx, |a, cx| {
                if next {
                    if a.route != Route::Tv {
                        a.route = Route::Tv;
                    }
                    a.epg_panel.read(cx).scroll_to_live();
                }
                cx.notify();
            });
        }
    });
}

pub fn toggle_always_on_top(window: &mut Window, cx: &mut App) {
    let next = {
        let ui = cx.default_global::<UiState>();
        ui.always_on_top = !ui.always_on_top;
        ui.always_on_top
    };
    let applied = pip::set_window_always_on_top(window, next);
    if applied {
        toast(
            cx,
            t(if next {
                "Always on top: On"
            } else {
                "Always on top: Off"
            }),
        );
    } else {
        cx.default_global::<UiState>().always_on_top = false;
        toast(
            cx,
            t("Always on top is managed by your window manager on this platform"),
        );
    }
    cx.defer(|cx| {
        if let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) {
            app.update(cx, |_, cx| cx.notify());
        }
    });
}

pub fn restore_window(window: &mut Window) {
    #[cfg(windows)]
    {
        let _ = crate::tray::restore(window);
    }
    #[cfg(not(windows))]
    let _ = window;
}

const MINI_WIDTH_KEY: &str = "mini_player_width";
const MINI_DEFAULT_WIDTH: f32 = 360.0;
const MINI_MIN_WIDTH: f32 = 240.0;
const MINI_MAX_WIDTH: f32 = 760.0;
const MINI_BAR_HEIGHT: f32 = 46.0;
const MINI_MARGIN: f32 = 16.0;

#[derive(Clone, Copy)]
enum MiniResizeAxis {
    Left,
    Top,
    TopLeft,
}

#[derive(Clone, Copy)]
struct MiniResizeDrag {
    axis: MiniResizeAxis,
    start_pos: Point<Pixels>,
    start_width: f32,
}

/// Top-level window shell hosting `AppView` and the `SlotFollower` video surface
/// so video frame updates only repaint `PlayerView` without rebuilding `AppView`.
pub struct Shell {
    app: Entity<AppView>,
    player_view: Entity<PlayerView>,
    mini_flag: std::rc::Rc<std::cell::Cell<bool>>,
    last_mini_sig: (Option<String>, bool),
    mini_width: f32,
    mini_drag: Option<MiniResizeDrag>,
    _player_sub: Subscription,
    _bounds: Subscription,
    _activation: Subscription,
    save_bounds: Option<Task<()>>,
}

#[cfg(windows)]
fn is_window_minimized(window: &Window) -> bool {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    #[link(name = "user32")]
    unsafe extern "system" {
        fn IsIconic(hwnd: isize) -> i32;
    }
    if crate::tray::is_hidden(window) {
        return true;
    }
    if let Ok(h) = HasWindowHandle::window_handle(window)
        && let RawWindowHandle::Win32(w) = h.as_raw()
    {
        // SAFETY: Valid live HWND owned by this window.
        return unsafe { IsIconic(w.hwnd.get()) != 0 };
    }
    false
}

#[cfg(not(windows))]
fn is_window_minimized(_window: &Window) -> bool {
    false
}

impl Shell {
    pub fn new(app: Entity<AppView>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let pl = player(cx);
        let init_mini_sig = {
            let p = pl.read(cx);
            (p.current.as_ref().map(|c| c.id.clone()), p.paused)
        };
        let _player_sub = cx.observe(&pl, |this: &mut Shell, pl, cx| {
            let sig = {
                let p = pl.read(cx);
                (p.current.as_ref().map(|c| c.id.clone()), p.paused)
            };
            if sig != this.last_mini_sig {
                this.last_mini_sig = sig;
                cx.notify();
            }
        });
        let player_view = cx.new(|cx| PlayerView::new(pl, cx));
        let mini_flag = player_view.read(cx).mini_flag.clone();
        cx.set_global(slot::PlayerSlot::default());
        cx.set_global(slot::MiniSlot::default());
        cx.set_global(UiState {
            fullscreen: window.is_fullscreen(),
            compact: false,
            always_on_top: false,
            sidebar_open: true,
            epg_panel_open: store::settings_snapshot().show_epg_panel,
        });
        crate::idle_inhibit::set_main_window(cx, window);
        crate::ui::pip::set_main_display(window, cx);

        let _activation = cx.observe_window_activation(window, |_, window, cx| {
            if window.is_window_active() {
                crate::ui::pip::set_main_display(window, cx);
                crate::ui::pip::main_window_minimized(false, cx);
            }
        });

        let _bounds = cx.observe_window_bounds(window, |this: &mut Shell, window, cx| {
            let minimized = is_window_minimized(window);
            if !minimized {
                crate::ui::pip::set_main_display(window, cx);
            }
            crate::ui::pip::main_window_minimized(minimized, cx);

            let fs = window.is_fullscreen();
            let ui = cx.default_global::<UiState>();
            if ui.fullscreen != fs {
                ui.fullscreen = fs;
                this.app.update(cx, |_, cx| cx.notify());
            }
            #[cfg(windows)]
            {
                let hidden = crate::tray::is_hidden(window);
                crate::idle_inhibit::set_main_visible(cx, !hidden && !minimized);
            }
            if !minimized {
                this.save_bounds = Some(cx.spawn_in(window, async move |_, cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(350))
                        .await;
                    let _ = cx.update(|window, cx| crate::save_window_bounds(window, cx));
                }));
            }
        });

        let mini_width = store::kv_get(MINI_WIDTH_KEY)
            .and_then(|s| s.parse::<f32>().ok())
            .filter(|w| w.is_finite())
            .unwrap_or(MINI_DEFAULT_WIDTH)
            .clamp(MINI_MIN_WIDTH, MINI_MAX_WIDTH);

        Self {
            app,
            player_view,
            mini_flag,
            last_mini_sig: init_mini_sig,
            mini_width,
            mini_drag: None,
            _player_sub,
            _bounds,
            _activation,
            save_bounds: None,
        }
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::display::mark_drawn();
        let (route, digit_buf) = {
            let a = self.app.read(cx);
            (a.route, a.digit_buffer.clone())
        };
        let toasts = cx.default_global::<Toasts>().items.clone();
        let p = pal(cx);

        // In-app Miniplayer (Stream Tube style): when navigating away from TV while a stream
        // is active and OS PiP isn't open, keep the video visible in the bottom-right corner.
        let mini_info = if route != Route::Tv && !pip::is_open(cx) {
            let pl = player(cx).read(cx);
            pl.current.as_ref().map(|cur| {
                (
                    cur.title.clone(),
                    cur.group.clone(),
                    pl.active_channel
                        .as_ref()
                        .map(|c| c.number)
                        .filter(|&n| n > 0),
                    pl.paused,
                    pl.is_live(),
                )
            })
        } else {
            None
        };
        let show_mini = mini_info.is_some();
        self.mini_flag.set(show_mini);
        let mini_slot = cx.global::<slot::MiniSlot>().for_window(window);

        // Preview channel name matching typed numeric digits (0-9 keypad zapping).
        let digit_preview = (!digit_buf.is_empty()).then(|| {
            let num = digit_buf.parse::<u32>().ok();
            let matched = num.and_then(iptv_store::find_channel_by_number);
            (digit_buf, matched.map(|c| c.name))
        });

        let vp = window.viewport_size();
        let mini_max_w = (f32::from(vp.width) - 48.0)
            .min((f32::from(vp.height) - 140.0) * 16.0 / 9.0)
            .clamp(MINI_MIN_WIDTH, MINI_MAX_WIDTH);
        let mw = self.mini_width.clamp(MINI_MIN_WIDTH, mini_max_w);
        let mh = (mw * 9.0 / 16.0).round();
        let mini_total_h = mh + MINI_BAR_HEIGHT;
        let mini_resizing = self.mini_drag.is_some();

        div()
            .relative()
            .size_full()
            .bg(p.bg)
            .text_color(p.text)
            .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, window, cx| {
                let Some(drag) = this.mini_drag else {
                    return;
                };
                if ev.pressed_button != Some(MouseButton::Left) {
                    this.mini_drag = None;
                    store::kv_set(MINI_WIDTH_KEY, &format!("{:.0}", this.mini_width));
                    cx.notify();
                    return;
                }
                let dx = f32::from(drag.start_pos.x - ev.position.x);
                let dy = f32::from(drag.start_pos.y - ev.position.y);
                let delta = match drag.axis {
                    MiniResizeAxis::Left => dx,
                    MiniResizeAxis::Top => dy * (16.0 / 9.0),
                    MiniResizeAxis::TopLeft => {
                        let dy_w = dy * (16.0 / 9.0);
                        if dx.abs() >= dy_w.abs() { dx } else { dy_w }
                    }
                };
                let cur_vp = window.viewport_size();
                let max_w = (f32::from(cur_vp.width) - 48.0)
                    .min((f32::from(cur_vp.height) - 140.0) * 16.0 / 9.0)
                    .clamp(MINI_MIN_WIDTH, MINI_MAX_WIDTH);
                let next_w = (drag.start_width + delta).clamp(MINI_MIN_WIDTH, max_w);
                if (next_w - this.mini_width).abs() >= 1.0 {
                    this.mini_width = next_w;
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if this.mini_drag.take().is_some() {
                        store::kv_set(MINI_WIDTH_KEY, &format!("{:.0}", this.mini_width));
                        cx.notify();
                    }
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if this.mini_drag.take().is_some() {
                        store::kv_set(MINI_WIDTH_KEY, &format!("{:.0}", this.mini_width));
                        cx.notify();
                    }
                }),
            )
            .child(self.app.clone())
            .when(route == Route::Tv, |d| {
                d.child(pip::main_surface(&self.player_view, window, cx))
            })
            // Stream Tube-style floating resizable in-app Miniplayer when browsing EPG / Playlists / Settings
            .when_some(mini_info, |d, (title, group, ch_num, paused, is_live)| {
                let mini_slot_canvas = mini_slot.clone();
                let mini_slot_follow = mini_slot.clone();
                let pv = self.player_view.clone();
                d.child(
                    div()
                        .id("in-app-miniplayer")
                        .absolute()
                        .right(px(MINI_MARGIN))
                        .bottom(px(MINI_MARGIN))
                        .w(px(mw))
                        .rounded_xl()
                        .overflow_hidden()
                        .bg(p.surface)
                        .border_1()
                        .border_color(if mini_resizing { p.accent } else { p.border })
                        .shadow_xl()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .w_full()
                                .h(px(mh))
                                .bg(black())
                                .cursor_pointer()
                                .child(slot::slot_canvas(mini_slot_canvas)),
                        )
                        .child(
                            div()
                                .h(px(MINI_BAR_HEIGHT))
                                .px_3()
                                .bg(p.surface)
                                .border_t_1()
                                .border_color(p.border)
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(
                                    div()
                                        .id("mini-title-back")
                                        .flex()
                                        .flex_col()
                                        .min_w_0()
                                        .flex_1()
                                        .cursor_pointer()
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap_1p5()
                                                .when(is_live, |b| {
                                                    b.child(
                                                        div()
                                                            .size(px(6.))
                                                            .flex_none()
                                                            .rounded_full()
                                                            .bg(rgb(0xef4444)),
                                                    )
                                                })
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(p.text)
                                                        .truncate()
                                                        .child(match ch_num {
                                                            Some(n) => format!("#{n} {title}"),
                                                            None => title,
                                                        }),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(p.text2)
                                                .truncate()
                                                .child(group),
                                        )
                                        .on_click(|_, window, cx| {
                                            go_to(Route::Tv, window, cx);
                                        }),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_0p5()
                                        .flex_none()
                                        .child(
                                            icon_button(
                                                "mini-play",
                                                if paused { "play-fill" } else { "pause-fill" },
                                                cx,
                                            )
                                            .on_click(|_, _, cx| {
                                                player(cx).update(cx, |pl, cx| pl.toggle_pause(cx));
                                            }),
                                        )
                                        .child(
                                            icon_button("mini-pip", "picture-in-picture", cx)
                                                .on_click(|_, _, cx| {
                                                    pip::open(cx);
                                                }),
                                        )
                                        .child(
                                            icon_button("mini-expand", "maximize", cx).on_click(
                                                |_, window, cx| {
                                                    go_to(Route::Tv, window, cx);
                                                },
                                            ),
                                        )
                                        .child(icon_button("mini-close", "x", cx).on_click(
                                            |_, _, cx| {
                                                player(cx).update(cx, |pl, cx| pl.stop(cx));
                                                cx.refresh_windows();
                                            },
                                        )),
                                ),
                        ),
                )
                .child(slot::SlotFollower::with_slot(mini_slot_follow, pv))
                // Resize handles layered above SlotFollower so edges & top-left corner are always grabbable
                .child(
                    div()
                        .id("mini-rz-left")
                        .absolute()
                        .right(px(MINI_MARGIN + mw - 4.0))
                        .bottom(px(MINI_MARGIN))
                        .w(px(8.))
                        .h(px(mini_total_h - 14.0))
                        .cursor_ew_resize()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                this.mini_drag = Some(MiniResizeDrag {
                                    axis: MiniResizeAxis::Left,
                                    start_pos: ev.position,
                                    start_width: mw,
                                });
                                cx.notify();
                            }),
                        ),
                )
                .child(
                    div()
                        .id("mini-rz-top")
                        .absolute()
                        .right(px(MINI_MARGIN))
                        .bottom(px(MINI_MARGIN + mini_total_h - 4.0))
                        .w(px(mw - 14.0))
                        .h(px(8.))
                        .cursor_ns_resize()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                this.mini_drag = Some(MiniResizeDrag {
                                    axis: MiniResizeAxis::Top,
                                    start_pos: ev.position,
                                    start_width: mw,
                                });
                                cx.notify();
                            }),
                        ),
                )
                .child(
                    div()
                        .id("mini-rz-tl")
                        .absolute()
                        .right(px(MINI_MARGIN + mw - 12.0))
                        .bottom(px(MINI_MARGIN + mini_total_h - 12.0))
                        .size(px(18.))
                        .rounded_tl_xl()
                        .cursor_nwse_resize()
                        .hover(move |s| s.bg(hsla(0., 0., 1., 0.16)))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                this.mini_drag = Some(MiniResizeDrag {
                                    axis: MiniResizeAxis::TopLeft,
                                    start_pos: ev.position,
                                    start_width: mw,
                                });
                                cx.notify();
                            }),
                        ),
                )
            })
            // Numeric 0-9 keypad channel zapping OSD overlay
            .when_some(digit_preview, |d, (digits, name)| {
                d.child(
                    div()
                        .absolute()
                        .top(px(58.))
                        .right_6()
                        .px_4()
                        .py_2p5()
                        .rounded_xl()
                        .bg(hsla(0., 0., 0., 0.82))
                        .border_1()
                        .border_color(hsla(0., 0., 1., 0.18))
                        .shadow_lg()
                        .flex()
                        .flex_col()
                        .items_end()
                        .gap_0p5()
                        .child(
                            div()
                                .text_2xl()
                                .font_weight(FontWeight::BOLD)
                                .text_color(white())
                                .child(format!("#{digits}")),
                        )
                        .when_some(name, |box_d, ch_name| {
                            box_d.child(
                                div()
                                    .text_xs()
                                    .text_color(hsla(0., 0., 1., 0.85))
                                    .child(ch_name),
                            )
                        }),
                )
            })
            .when(!toasts.is_empty(), |d| {
                d.child(
                    div()
                        .absolute()
                        .left_4()
                        .bottom_4()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .children(toasts.into_iter().map(|t_item| {
                            motion::toast_in(
                                SharedString::from(format!("toast-{}", t_item.id)),
                                div()
                                    .px_4()
                                    .py_2()
                                    .rounded_lg()
                                    .bg(p.surface2)
                                    .border_1()
                                    .border_color(p.border)
                                    .shadow_md()
                                    .text_sm()
                                    .text_color(p.text)
                                    .child(t_item.text),
                            )
                        })),
                )
            })
    }
}

pub struct AppView {
    pub route: Route,
    focus: FocusHandle,
    tv_sidebar: Entity<TvSidebar>,
    epg_panel: Entity<TvEpgPanel>,
    epg_page: Option<Entity<EpgPage>>,
    sources_page: Option<Entity<SourcesPage>>,
    settings_page: Option<Entity<SettingsPage>>,
    previous_channel_key: Option<String>,
    digit_buffer: String,
    digit_timer: Option<Task<()>>,
    _sched_task: Task<()>,
}

impl AppView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.set_global(AppHandle(cx.entity().downgrade()));
        let _ = image_cache::init(cx);

        let tv_sidebar = cx.new(|cx| TvSidebar::new(window, cx));
        let epg_panel = cx.new(TvEpgPanel::new);
        let focus = cx.focus_handle();
        window.focus(&focus, cx);

        // Auto-play the last watched channel on startup (or channel #1 if no history exists).
        cx.defer(|cx| {
            if player(cx).read(cx).current.is_none()
                && let Some(ch) = iptv_store::startup_channel()
            {
                play_channel_with_history(ch, cx);
            }
        });

        // Background recording scheduler ticker (checks due scheduled recordings every 5s)
        let _sched_task = cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(Duration::from_secs(5)).await;
            let notices = blocking(crate::iptv::record::tick_scheduler).await;
            if !notices.is_empty() {
                let _ = this.update(cx, |app, cx| {
                    for msg in notices {
                        toast(cx, msg);
                    }
                    if let Some(ep) = &app.epg_page {
                        ep.update(cx, |p, cx| p.reload(cx));
                    }
                });
            }
        });

        Self {
            route: Route::Tv,
            focus,
            tv_sidebar,
            epg_panel,
            epg_page: None,
            sources_page: None,
            settings_page: None,
            previous_channel_key: None,
            digit_buffer: String::new(),
            digit_timer: None,
            _sched_task,
        }
    }

    fn go(&mut self, route: Route, window: &mut Window, cx: &mut Context<Self>) {
        if route == Route::Settings && self.settings_page.is_none() {
            self.settings_page = Some(cx.new(|cx| SettingsPage::new(window, cx)));
        }
        if route == Route::Epg && self.epg_page.is_none() {
            self.epg_page = Some(cx.new(|cx| EpgPage::new(window, cx)));
        } else if route == Route::Epg
            && self.route != Route::Epg
            && let Some(ep) = self.epg_page.clone()
        {
            cx.defer(move |cx| ep.update(cx, |p, cx| p.reload(cx)));
        }
        if route == Route::Sources && self.sources_page.is_none() {
            self.sources_page = Some(cx.new(|cx| SourcesPage::new(window, cx)));
        } else if route == Route::Sources
            && self.route != Route::Sources
            && let Some(sp) = self.sources_page.clone()
        {
            cx.defer(move |cx| sp.update(cx, |p, cx| p.reload(cx)));
        }
        if route != Route::Tv {
            slot::clear_slot(window, cx);
            cx.default_global::<UiState>().compact = false;
        }
        self.route = route;
        cx.notify();
    }

    fn step_channel(&mut self, delta: isize, cx: &mut Context<Self>) {
        let channels: Vec<ChannelRecord> = self.tv_sidebar.read(cx).channels().to_vec();
        if channels.is_empty() {
            return;
        }
        let active_key = {
        let pl = player(cx).read(cx);
        pl.active_channel
            .as_ref()
            .map(|c| c.channel_key.clone())
            .or_else(|| pl.current.as_ref().map(|c| c.id.clone()))
    };
        let cur_idx = active_key
            .as_deref()
            .and_then(|k| channels.iter().position(|c| c.channel_key == k));
        let len = channels.len() as isize;
        let next_idx = match cur_idx {
            Some(i) => ((i as isize + delta).rem_euclid(len)) as usize,
            None => 0,
        };
        play_channel_with_history(channels[next_idx].clone(), cx);
    }

    fn switch_previous_channel(&mut self, cx: &mut Context<Self>) {
        let Some(prev_key) = self.previous_channel_key.clone() else {
            return;
        };
        if let Some(ch) = iptv_store::find_channel_by_key(&prev_key) {
            play_channel_with_history(ch, cx);
        }
    }

    fn push_digit(&mut self, digit: char, cx: &mut Context<Self>) {
        if self.digit_buffer.len() >= 4 {
            self.digit_buffer.clear();
        }
        self.digit_buffer.push(digit);
        self.digit_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1200))
                .await;
            let _ = this.update(cx, |app, cx| app.commit_digits(cx));
        }));
        cx.notify();
    }

    fn commit_digits(&mut self, cx: &mut Context<Self>) {
        self.digit_timer = None;
        let raw = std::mem::take(&mut self.digit_buffer);
        if raw.is_empty() {
            return;
        }
        if let Ok(num) = raw.parse::<u32>() {
            if let Some(ch) = iptv_store::find_channel_by_number(num) {
                play_channel_with_history(ch, cx);
            } else {
                toast(cx, tf!("Channel #{0} not found", num));
            }
        }
        cx.notify();
    }

    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.route != Route::Tv || self.tv_sidebar.read(cx).is_search_focused(window, cx) {
            if ev.keystroke.key.eq_ignore_ascii_case("escape") {
                if self.route != Route::Tv {
                    self.go(Route::Tv, window, cx);
                    cx.stop_propagation();
                    return;
                }
                window.focus(&self.focus, cx);
                cx.stop_propagation();
                return;
            }
            if self.route != Route::Tv {
                let settings = store::settings_snapshot();
                if shortcuts::match_in(&settings.shortcuts, &[Action::OpenSettings], ev)
                    == Some(Action::OpenSettings)
                {
                    let next = if self.route == Route::Settings {
                        Route::Tv
                    } else {
                        Route::Settings
                    };
                    self.go(next, window, cx);
                    cx.stop_propagation();
                }
            }
            return;
        }

        let m = &ev.keystroke.modifiers;
        let plain = !m.control && !m.alt && !m.platform;

        // 0-9 numeric channel zapping
        if plain
            && !m.shift
            && ev.keystroke.key.len() == 1
            && let Some(ch) = ev.keystroke.key.chars().next()
            && ch.is_ascii_digit()
        {
            self.push_digit(ch, cx);
            cx.stop_propagation();
            return;
        }
        if !self.digit_buffer.is_empty() {
            if ev.keystroke.key.eq_ignore_ascii_case("enter")
                || ev.keystroke.key.eq_ignore_ascii_case("return")
            {
                self.commit_digits(cx);
                cx.stop_propagation();
                return;
            }
            if ev.keystroke.key.eq_ignore_ascii_case("escape") {
                self.digit_buffer.clear();
                self.digit_timer = None;
                cx.notify();
                cx.stop_propagation();
                return;
            }
        }

        if ev.keystroke.key.eq_ignore_ascii_case("escape") {
            if window.is_fullscreen() {
                window.toggle_fullscreen();
                cx.default_global::<UiState>().fullscreen = window.is_fullscreen();
                cx.notify();
                cx.stop_propagation();
                return;
            }
            if cx.global::<UiState>().compact {
                self.toggle_compact_self(cx);
                cx.stop_propagation();
                return;
            }
        }

        let settings = store::settings_snapshot();
        let action = shortcuts::match_in(&settings.shortcuts, shortcuts::ALL, ev);
        let space = plain && ev.keystroke.key.eq_ignore_ascii_case("space");

        match action {
            Some(Action::OpenSettings) => {
                let next = if self.route == Route::Settings {
                    Route::Tv
                } else {
                    Route::Settings
                };
                self.go(next, window, cx);
            }
            Some(Action::ToggleSidebar) => {
                let ui = cx.default_global::<UiState>();
                ui.sidebar_open = !ui.sidebar_open;
                cx.notify();
            }
            Some(Action::FocusSearch) => {
                cx.default_global::<UiState>().sidebar_open = true;
                cx.default_global::<UiState>().compact = false;
                let fh = self.tv_sidebar.read(cx).search_focus_handle(cx);
                window.focus(&fh, cx);
                cx.notify();
            }
            Some(Action::RefreshSources) => {
                if self.sources_page.is_none() {
                    self.sources_page = Some(cx.new(|cx| SourcesPage::new(window, cx)));
                }
                if let Some(sp) = &self.sources_page {
                    sp.update(cx, |p, cx| p.refresh_all(cx));
                }
            }
            Some(Action::OpenEpg) => {
                let next = {
                    let ui = cx.default_global::<UiState>();
                    ui.epg_panel_open = !ui.epg_panel_open;
                    ui.epg_panel_open
                };
                store::update_settings(|s| s.show_epg_panel = next);
                if next {
                    self.epg_panel.read(cx).scroll_to_live();
                }
                cx.notify();
            }
            Some(Action::Record) => {
                player(cx).update(cx, |pl, cx| pl.toggle_recording(cx));
            }
            Some(Action::Fullscreen) => {
                window.toggle_fullscreen();
                cx.default_global::<UiState>().fullscreen = window.is_fullscreen();
                cx.notify();
            }
            Some(Action::CompactMode) => self.toggle_compact_self(cx),
            Some(Action::AlwaysOnTop) => self.toggle_always_on_top_self(window, cx),
            Some(Action::Pip) => pip::toggle(cx),
            Some(Action::ZoomIn) => {
                store::update_settings(|s| s.ui_scale = store::ui_scale_step(s.ui_scale, 1));
                apply_theme(Some(window), cx);
                cx.refresh_windows();
            }
            Some(Action::ZoomOut) => {
                store::update_settings(|s| s.ui_scale = store::ui_scale_step(s.ui_scale, -1));
                apply_theme(Some(window), cx);
                cx.refresh_windows();
            }
            Some(Action::ResetZoom) => {
                store::update_settings(|s| s.ui_scale = store::UI_SCALE_DEFAULT);
                apply_theme(Some(window), cx);
                cx.refresh_windows();
            }
            Some(Action::AspectRatio) => {
                let next = aspect::next_mode(&settings.aspect_mode);
                store::update_settings(|s| s.aspect_mode = next.into());
                toast(
                    cx,
                    format!("{}: {}", t("Aspect ratio"), t(aspect::label(next))),
                );
                cx.refresh_windows();
            }
            Some(Action::PlayPause) if !ev.is_held => {
                player(cx).update(cx, |pl, cx| {
                    if pl.current.is_some() {
                        pl.toggle_pause_with_feedback(cx);
                    }
                });
            }
            None if space && !ev.is_held => {
                player(cx).update(cx, |pl, cx| {
                    if pl.current.is_some() {
                        pl.toggle_pause_with_feedback(cx);
                    }
                });
            }
            Some(Action::VolumeUp) => {
                player(cx).update(cx, |pl, cx| {
                    pl.set_volume(pl.volume + 5.0);
                    pl.show_keyboard_feedback(KeyboardFeedback::Volume(pl.volume), cx);
                });
            }
            Some(Action::VolumeDown) => {
                player(cx).update(cx, |pl, cx| {
                    pl.set_volume(pl.volume - 5.0);
                    pl.show_keyboard_feedback(KeyboardFeedback::Volume(pl.volume), cx);
                });
            }
            Some(Action::Mute) => {
                player(cx).update(cx, |pl, cx| pl.toggle_mute_with_feedback(cx));
            }
            Some(Action::ReloadStream) => {
                player(cx).update(cx, |pl, cx| pl.reload(cx));
            }
            Some(Action::NextStreamSource) => {
                player(cx).update(cx, |pl, cx| pl.next_stream(cx));
            }
            Some(Action::ChannelUp) => {
                self.step_channel(1, cx);
            }
            Some(Action::ChannelDown) => {
                self.step_channel(-1, cx);
            }
            Some(Action::PreviousChannel) => {
                self.switch_previous_channel(cx);
            }
            Some(Action::AudioTrack) => {
                player(cx).update(cx, |pl, cx| pl.cycle_audio_track(cx));
            }
            Some(Action::Subtitles) => {
                player(cx).update(cx, |pl, cx| pl.cycle_subtitles(cx));
            }
            Some(Action::Screenshot) => {
                player(cx).update(cx, |pl, cx| pl.screenshot(cx));
            }
            Some(Action::RotateVideo) => {
                player(cx).update(cx, |pl, cx| {
                    pl.cycle_rotation();
                    cx.notify();
                });
            }
            Some(Action::Stats) => {
                player(cx).update(cx, |pl, cx| {
                    pl.show_stats = !pl.show_stats;
                    cx.notify();
                });
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    fn toggle_compact_self(&mut self, cx: &mut Context<Self>) {
        let next = {
            let ui = cx.default_global::<UiState>();
            ui.compact = !ui.compact;
            ui.compact
        };
        toast(
            cx,
            t(if next {
                "Compact mode enabled (press T or Esc to exit)"
            } else {
                "Compact mode disabled"
            }),
        );
        if next {
            if self.route != Route::Tv {
                self.route = Route::Tv;
            }
            self.epg_panel.read(cx).scroll_to_live();
        }
        cx.notify();
    }

    fn toggle_always_on_top_self(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next = {
            let ui = cx.default_global::<UiState>();
            ui.always_on_top = !ui.always_on_top;
            ui.always_on_top
        };
        let applied = pip::set_window_always_on_top(window, next);
        if applied {
            toast(
                cx,
                t(if next {
                    "Always on top: On"
                } else {
                    "Always on top: Off"
                }),
            );
        } else {
            cx.default_global::<UiState>().always_on_top = false;
            toast(
                cx,
                t("Always on top is managed by your window manager on this platform"),
            );
        }
        cx.notify();
    }

    fn render_titlebar(&self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let p = pal(cx);
        let ui = *cx.global::<UiState>();

        let bar = div()
            .id("titlebar")
            .h(px(44.))
            .w_full()
            .px_3()
            .bg(p.surface)
            .border_b_1()
            .border_color(p.border)
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        icon_button("toggle-sidebar", "panel-left", cx).on_click(cx.listener(
                            |this, _, _, cx| {
                                let ui = cx.default_global::<UiState>();
                                ui.sidebar_open = !ui.sidebar_open;
                                if this.route != Route::Tv {
                                    this.route = Route::Tv;
                                }
                                cx.notify();
                            },
                        )),
                    )
                    .child(
                        div()
                            .id("brand-home")
                            .flex()
                            .items_center()
                            .gap_2()
                            .cursor_pointer()
                            .child(logo(px(22.)))
                            .child(wordmark(cx))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.go(Route::Tv, window, cx);
                            })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_0p5()
                    .p_0p5()
                    .rounded_lg()
                    .bg(p.bg)
                    .border_1()
                    .border_color(p.border)
                    .child(
                        nav_tab("nav-tv", "tv", t("TV"), self.route == Route::Tv, cx).on_click(
                            cx.listener(|this, _, window, cx| {
                                this.go(Route::Tv, window, cx);
                            }),
                        ),
                    )
                    .child(
                        nav_tab(
                            "nav-epg",
                            "sliders-horizontal",
                            t("Channel Manager"),
                            self.route == Route::Epg,
                            cx,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.go(Route::Epg, window, cx);
                        })),
                    )
                    .child(
                        nav_tab(
                            "nav-sources",
                            "list",
                            t("Playlists"),
                            self.route == Route::Sources,
                            cx,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.go(Route::Sources, window, cx);
                        })),
                    )
                    .child(
                        nav_tab(
                            "nav-settings",
                            "settings",
                            t("Settings"),
                            self.route == Route::Settings,
                            cx,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.go(Route::Settings, window, cx);
                        })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_0p5()
                    .child(
                        div()
                            .id("toggle-epg-panel")
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .size_8()
                            .rounded_lg()
                            .cursor_pointer()
                            .when(ui.epg_panel_open && self.route == Route::Tv, |d| d.bg(p.hover))
                            .hover(move |s| s.bg(p.hover))
                            .child(
                                icon("panel-right").size_4().text_color(
                                    if ui.epg_panel_open && self.route == Route::Tv {
                                        p.accent
                                    } else {
                                        p.text2
                                    },
                                ),
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                let next = {
                                    let ui = cx.default_global::<UiState>();
                                    ui.epg_panel_open = !ui.epg_panel_open;
                                    ui.epg_panel_open
                                };
                                store::update_settings(|s| s.show_epg_panel = next);
                                if next {
                                    if this.route != Route::Tv {
                                        this.route = Route::Tv;
                                    }
                                    this.epg_panel.read(cx).scroll_to_live();
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .id("win-pin")
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .size_8()
                            .rounded_lg()
                            .cursor_pointer()
                            .when(ui.always_on_top, |d| d.bg(p.hover))
                            .hover(move |s| s.bg(p.hover))
                            .child(
                                icon("pin")
                                    .size_4()
                                    .text_color(if ui.always_on_top { p.accent } else { p.text2 }),
                            )
                            .on_click(|_, window, cx| {
                                toggle_always_on_top(window, cx);
                            }),
                    )
                    .child(
                        div()
                            .id("win-pip")
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .size_8()
                            .rounded_lg()
                            .cursor_pointer()
                            .when(pip::is_open(cx), |d| d.bg(p.hover))
                            .hover(move |s| s.bg(p.hover))
                            .child(icon("picture-in-picture").size_4().text_color(
                                if pip::is_open(cx) {
                                    p.accent
                                } else {
                                    p.text2
                                },
                            ))
                            .on_click(|_, _, cx| {
                                pip::toggle(cx);
                            }),
                    )
                    .child(div().w(px(1.)).h(px(18.)).bg(p.border).mx_1p5())
                    .child(
                        icon_button("win-min", "minus", cx).on_click(|_, window, cx| {
                            pip::main_window_minimized(true, cx);
                            #[cfg(windows)]
                            if crate::tray::hide(window) {
                                crate::idle_inhibit::set_main_visible(cx, false);
                                return;
                            }
                            window.minimize_window();
                        }),
                    )
                    .child(
                        icon_button("win-max", "square", cx).on_click(|_, window, _| {
                            window.zoom_window();
                        }),
                    )
                    .child(
                        div()
                            .id("win-close")
                            .flex()
                            .items_center()
                            .justify_center()
                            .size_9()
                            .rounded_full()
                            .cursor_pointer()
                            .hover(|s| s.bg(rgb(0xdc2626)))
                            .child(icon("x").size_4().text_color(p.text))
                            .on_click(|_, window, _| {
                                window.remove_window();
                            }),
                    ),
            );

        #[cfg(any(target_os = "linux", target_os = "windows"))]
        {
            topbar_drag::wrap(bar, window, cx)
        }
        #[cfg(not(any(target_os = "linux", target_os = "windows")))]
        {
            div().child(bar)
        }
    }

    fn render_tv_body(&self, cx: &mut Context<Self>) -> Div {
        let ui = *cx.global::<UiState>();
        let show_sidebar = ui.sidebar_open && !ui.fullscreen && !ui.compact;
        let show_epg = ui.epg_panel_open && !ui.fullscreen && !ui.compact;
        let side_right = store::settings_snapshot().sidebar_side == "right";

        let video_pane = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .bg(black())
            .child(slot::player_slot(cx));

        let mut row = div().flex_1().min_h_0().w_full().flex();
        if show_sidebar && !side_right {
            row = row.child(self.tv_sidebar.clone()).child(video_pane);
        } else if show_sidebar && side_right {
            row = row.child(video_pane).child(self.tv_sidebar.clone());
        } else {
            row = row.child(video_pane);
        }
        if show_epg {
            row = row.child(self.epg_panel.clone());
        }
        row
    }
}

impl Render for AppView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::perf::add(&crate::perf::APP_RENDERS, 1);
        let ui = *cx.global::<UiState>();

        div()
            .id("app-root")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .size_full()
            .flex()
            .flex_col()
            .when(!ui.fullscreen && !ui.compact, |d| {
                d.child(self.render_titlebar(window, cx))
            })
            .child(match self.route {
                Route::Tv => self.render_tv_body(cx).into_any_element(),
                Route::Epg => {
                    if let Some(page) = &self.epg_page {
                        div()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .child(page.clone())
                            .into_any_element()
                    } else {
                        div().flex_1().into_any_element()
                    }
                }
                Route::Sources => {
                    if let Some(page) = &self.sources_page {
                        div()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .child(page.clone())
                            .into_any_element()
                    } else {
                        div().flex_1().into_any_element()
                    }
                }
                Route::Settings => {
                    if let Some(page) = &self.settings_page {
                        div()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .child(page.clone())
                            .into_any_element()
                    } else {
                        div().flex_1().into_any_element()
                    }
                }
            })
    }
}

fn nav_tab(
    id: &'static str,
    icon_name: &'static str,
    label: &str,
    active: bool,
    cx: &App,
) -> Stateful<Div> {
    let p = pal(cx);
    div()
        .id(id)
        .flex()
        .items_center()
        .gap_1p5()
        .h(px(28.))
        .px_3()
        .rounded_md()
        .cursor_pointer()
        .text_xs()
        .font_weight(if active {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::MEDIUM
        })
        .when(active, |d| d.bg(p.surface2).text_color(p.text))
        .when(!active, |d| {
            d.text_color(p.text2)
                .hover(move |st| st.bg(p.surface).text_color(p.text))
        })
        .child(
            icon(icon_name)
                .size_3p5()
                .text_color(if active { p.accent } else { p.text2 }),
        )
        .child(label.to_string())
}
