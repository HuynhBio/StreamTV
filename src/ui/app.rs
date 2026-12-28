//! StreamTV desktop shell: custom titlebar, left/right virtualized TV sidebar,
//! M3U Manager, Settings, compact/frameless mode, always-on-top, numeric 0-9 zapping, and shortcuts.
use super::pages::epg::EpgPage;
use super::pages::epg_panel::TvEpgPanel;
use super::pages::settings::SettingsPage;
use super::pages::sources::SourcesPage;
use super::pages::tv::TvSidebar;
use super::*;
use crate::i18n::{t, tf};
use crate::iptv::merge::fold_vietnamese;
use crate::iptv::store::{self as iptv_store, ChannelRecord};
use crate::player::aspect;
use crate::player::controller::{KeyboardFeedback, player};
use crate::player::view::PlayerView;
use crate::shortcuts::{self, Action};
use crate::store;
use gpui_kit::component::input::{Input, InputEvent, InputState};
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
    /// Active focused pane in Concept 5 (Tiling Minimal): 0 = Video, 1 = Channels, 2 = EPG
    pub tiling_focus: u8,
}
impl Global for UiState {}

#[cfg(windows)]
fn apply_transparent_frame(window: &Window, transparent: bool) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    #[link(name = "dwmapi")]
    unsafe extern "system" {
        fn DwmSetWindowAttribute(
            hwnd: isize,
            dw_attribute: u32,
            pv_attribute: *const std::ffi::c_void,
            cb_attribute: u32,
        ) -> i32;
    }
    const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
    const DWMWA_BORDER_COLOR: u32 = 34;
    const DWMWCP_DEFAULT: u32 = 0;
    const DWMWCP_DONOTROUND: u32 = 1;
    const DWMWA_COLOR_NONE: u32 = 0xFFFFFFFE;
    const DWMWA_COLOR_DEFAULT: u32 = 0xFFFFFFFF;

    if let Ok(h) = HasWindowHandle::window_handle(window)
        && let RawWindowHandle::Win32(w) = h.as_raw()
    {
        let hwnd = w.hwnd.get();
        let border_color = if transparent {
            DWMWA_COLOR_NONE
        } else {
            DWMWA_COLOR_DEFAULT
        };
        let corner_pref = if transparent {
            DWMWCP_DONOTROUND
        } else {
            DWMWCP_DEFAULT
        };
        // SAFETY: Valid live HWND owned by this window; DWM attributes are 4-byte DWORDs.
        unsafe {
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_BORDER_COLOR,
                (&raw const border_color).cast(),
                std::mem::size_of::<u32>() as u32,
            );
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                (&raw const corner_pref).cast(),
                std::mem::size_of::<u32>() as u32,
            );
        }
    }
}

#[cfg(not(windows))]
fn apply_transparent_frame(_window: &Window, _transparent: bool) {}

pub fn set_ui_preset(preset: UiPreset, window: &mut Window, cx: &mut App) {
    store::update_settings(|s| {
        s.ui_preset = preset.id().into();
        s.active_custom_layout = None;
    });
    apply_theme(Some(window), cx);
    let transparent = matches!(preset, UiPreset::Glass | UiPreset::Tiling);
    let bg_mode = if transparent {
        WindowBackgroundAppearance::Transparent
    } else {
        WindowBackgroundAppearance::Opaque
    };
    window.set_background_appearance(bg_mode);
    apply_transparent_frame(window, transparent);
    toast(cx, tf!("Preset: {0}", preset.label()));
    cx.refresh_windows();
}

pub fn set_custom_layout(id: &str, window: &mut Window, cx: &mut App) {
    let mut activated: Option<(UiPreset, String)> = None;
    store::update_settings(|s| {
        if let Some(layout) = s.custom_layouts.iter().find(|l| l.id == id).cloned() {
            let base = UiPreset::from_id(&layout.base_preset);
            s.ui_preset = base.id().into();
            s.glass_tint = layout.glass_tint;
            s.tiling_palette = layout.tiling_palette;
            s.active_custom_layout = Some(layout.id);
            activated = Some((base, layout.name));
        }
    });
    if let Some((base, name)) = activated {
        apply_theme(Some(window), cx);
        let transparent = matches!(base, UiPreset::Glass | UiPreset::Tiling);
        let bg_mode = if transparent {
            WindowBackgroundAppearance::Transparent
        } else {
            WindowBackgroundAppearance::Opaque
        };
        window.set_background_appearance(bg_mode);
        apply_transparent_frame(window, transparent);
        toast(cx, tf!("Preset: {0}", name));
        cx.refresh_windows();
    }
}

pub fn cycle_ui_layout(window: &mut Window, cx: &mut App) {
    let s = store::settings_snapshot();
    if let Some(active_id) = s.active_custom_layout.as_deref() {
        if let Some(pos) = s.custom_layouts.iter().position(|l| l.id == active_id)
            && let Some(next_layout) = s.custom_layouts.get(pos + 1)
        {
            set_custom_layout(&next_layout.id, window, cx);
            return;
        }
        set_ui_preset(UiPreset::Obsidian, window, cx);
        return;
    }
    let cur = UiPreset::from_id(&s.ui_preset);
    if cur == UiPreset::Tiling
        && let Some(first_custom) = s.custom_layouts.first()
    {
        set_custom_layout(&first_custom.id, window, cx);
    } else {
        set_ui_preset(cur.next(), window, cx);
    }
}

pub fn set_glass_tint(tint: GlassTint, window: &mut Window, cx: &mut App) {
    store::update_settings(|s| {
        s.glass_tint = tint.id().into();
        if let Some(active_id) = s.active_custom_layout.as_deref()
            && let Some(l) = s.custom_layouts.iter_mut().find(|l| l.id == active_id)
        {
            l.glass_tint = tint.id().into();
        }
    });
    apply_theme(Some(window), cx);
    cx.refresh_windows();
}

pub fn set_tiling_palette(palette: TilingPalette, window: &mut Window, cx: &mut App) {
    store::update_settings(|s| {
        s.tiling_palette = palette.id().into();
        if let Some(active_id) = s.active_custom_layout.as_deref()
            && let Some(l) = s.custom_layouts.iter_mut().find(|l| l.id == active_id)
        {
            l.tiling_palette = palette.id().into();
        }
    });
    apply_theme(Some(window), cx);
    cx.refresh_windows();
}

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

pub fn notify_db_ready(cx: &mut App) {
    if let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) {
        app.update(cx, |a, cx| a.on_db_ready(cx));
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
        app.update(cx, |a, cx| {
            a.refresh_playlist_summary();
            cx.notify();
        });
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
    last_overlay_sig: (Route, bool, usize, String, String),
    mini_width: f32,
    mini_drag: Option<MiniResizeDrag>,
    _app_sub: Subscription,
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
        let init_overlay_sig = {
            let a = app.read(cx);
            (
                a.route,
                a.palette_open,
                a.palette_selected,
                a.palette_query(cx),
                a.digit_buffer.clone(),
            )
        };
        let _app_sub = cx.observe(&app, |this: &mut Shell, app, cx| {
            let sig = {
                let a = app.read(cx);
                (
                    a.route,
                    a.palette_open,
                    a.palette_selected,
                    a.palette_query(cx),
                    a.digit_buffer.clone(),
                )
            };
            if sig != this.last_overlay_sig {
                this.last_overlay_sig = sig;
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
            tiling_focus: 0,
        });
        crate::idle_inhibit::set_main_window(cx, window);
        crate::ui::pip::set_main_display(window, cx);
        let init_transparent = matches!(pal(cx).preset, UiPreset::Glass | UiPreset::Tiling);
        apply_transparent_frame(window, init_transparent);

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

        let mini_width = MINI_DEFAULT_WIDTH;

        Self {
            app,
            player_view,
            mini_flag,
            last_mini_sig: init_mini_sig,
            last_overlay_sig: init_overlay_sig,
            mini_width,
            mini_drag: None,
            _app_sub,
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
        let (route, digit_buf, palette_open) = {
            let a = self.app.read(cx);
            (a.route, a.digit_buffer.clone(), a.palette_open)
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

        let transparent_gaps = matches!(p.preset, UiPreset::Glass | UiPreset::Tiling);

        div()
            .relative()
            .size_full()
            .font_family(UI_FONT)
            .when(!transparent_gaps, |d| d.bg(p.bg))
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
                        .rounded(px(10.))
                        .overflow_hidden()
                        .bg(p.surface)
                        .border_1()
                        .border_color(if mini_resizing {
                            p.accent
                        } else {
                            p.border_strong
                        })
                        .shadow_xl()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .w_full()
                                .h(px(mh))
                                .rounded_t(px(9.))
                                .bg(black())
                                .cursor_pointer()
                                .child(slot::slot_canvas(mini_slot_canvas)),
                        )
                        .child(
                            div()
                                .h(px(MINI_BAR_HEIGHT))
                                .px_3()
                                .rounded_b(px(9.))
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
                                                            .bg(p.status_live),
                                                    )
                                                })
                                                .child(
                                                    div()
                                                        .text_size(px(12.))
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
                                                .text_size(px(11.))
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
                        .top(px(52.))
                        .right(px(20.))
                        .px_4()
                        .py_2p5()
                        .rounded(px(10.))
                        .bg(p.hud)
                        .border_1()
                        .border_color(p.border_strong)
                        .shadow_lg()
                        .flex()
                        .flex_col()
                        .items_end()
                        .gap_0p5()
                        .child(
                            div()
                                .font_family(MONO_FONT)
                                .text_2xl()
                                .font_weight(FontWeight::BOLD)
                                .text_color(p.accent)
                                .child(format!("#{digits}")),
                        )
                        .when_some(name, |box_d, ch_name| {
                            box_d.child(
                                div()
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(p.text)
                                    .child(ch_name),
                            )
                        }),
                )
            })
            // Command Palette modal (Ctrl+K) layered above the video surface
            .when(palette_open, |d| {
                let app_handle = self.app.clone();
                let modal = self.app.read(cx).render_command_palette(app_handle, cx);
                d.child(modal)
            })
            // Toast notifications anchored bottom-right (above the player HUD or miniplayer)
            .when(!toasts.is_empty(), |d| {
                let toast_bottom = if show_mini {
                    px(MINI_MARGIN + mini_total_h + 12.0)
                } else if route == Route::Tv {
                    px(108.)
                } else {
                    px(16.)
                };
                d.child(
                    div()
                        .absolute()
                        .right(px(16.))
                        .bottom(toast_bottom)
                        .flex()
                        .flex_col()
                        .items_end()
                        .gap(px(8.))
                        .children(toasts.into_iter().map(|t_item| {
                            motion::toast_in(
                                SharedString::from(format!("toast-{}", t_item.id)),
                                div()
                                    .px(px(12.))
                                    .py(px(8.))
                                    .rounded(px(8.))
                                    .bg(p.surface)
                                    .border_1()
                                    .border_color(p.border_strong)
                                    .shadow_lg()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(
                                        div()
                                            .size(px(6.))
                                            .flex_none()
                                            .rounded_full()
                                            .bg(p.accent),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(p.text)
                                            .child(t_item.text),
                                    ),
                            )
                        })),
                )
            })
    }
}

#[derive(Clone)]
enum PaletteEntry {
    Channel(Box<ChannelRecord>),
    Command {
        id: &'static str,
        icon: &'static str,
        title: &'static str,
        shortcut: &'static str,
    },
}

const PALETTE_COMMANDS: &[(&str, &str, &str, &str)] = &[
    ("cmd-tv", "tv", "TV", ""),
    ("cmd-sources", "plus", "Playlists", ""),
    ("cmd-epg", "sliders-horizontal", "Channel Manager", ""),
    ("cmd-settings", "settings", "Settings", "Ctrl+,"),
    ("cmd-epg-drawer", "panel-right", "Toggle EPG drawer", "E"),
    ("cmd-sidebar", "panel-left", "Toggle channel sidebar", "Ctrl+B"),
    ("cmd-stats", "activity", "Toggle stream statistics", "Shift+I"),
    ("cmd-compact", "monitor", "Compact / frameless mode", "T"),
    ("cmd-pip", "picture-in-picture", "Picture-in-picture", "I"),
    ("cmd-preset-obsidian", "monitor", "Obsidian Native", ""),
    ("cmd-preset-glass", "monitor", "Flat Glass", ""),
    ("cmd-preset-matte", "monitor", "Soft Matte", ""),
    ("cmd-preset-tiling", "monitor", "Tiling Minimal", ""),
];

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
    palette_open: bool,
    palette_input: Entity<InputState>,
    palette_selected: usize,
    playlist_label: String,
    has_enabled_playlist: bool,
    last_titlebar_sig: (bool, Option<String>, bool, bool),
    _palette_sub: Subscription,
    _player_sub: Subscription,
    _sched_task: Task<()>,
}

impl AppView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.set_global(AppHandle(cx.entity().downgrade()));
        let _ = image_cache::init(cx);

        let tv_sidebar = cx.new(|cx| TvSidebar::new(window, cx));
        let epg_panel = cx.new(TvEpgPanel::new);
        let palette_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t("Search channels or commands…"))
        });
        let _palette_sub = cx.subscribe_in(
            &palette_input,
            window,
            |this: &mut Self, _, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => {
                    this.palette_selected = 0;
                    cx.notify();
                }
                InputEvent::PressEnter { .. } if this.palette_open => {
                    this.execute_selected_palette_item(window, cx);
                }
                _ => {}
            },
        );
        let pl = player(cx);
        let init_tb_sig = {
            let pr = pl.read(cx);
            (
                pr.show_stats,
                pr.current.as_ref().map(|c| c.id.clone()),
                pr.paused,
                pr.is_recording(),
            )
        };
        let _player_sub = cx.observe(&pl, |this: &mut Self, pl, cx| {
            let sig = {
                let pr = pl.read(cx);
                (
                    pr.show_stats,
                    pr.current.as_ref().map(|c| c.id.clone()),
                    pr.paused,
                    pr.is_recording(),
                )
            };
            if sig != this.last_titlebar_sig {
                this.last_titlebar_sig = sig;
                cx.notify();
            }
        });
        let focus = cx.focus_handle();
        window.focus(&focus, cx);

        // Background recording scheduler ticker (checks due scheduled recordings every 5s)
        let _sched_task = cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(Duration::from_secs(5)).await;
            if !store::is_db_ready() {
                continue;
            }
            let notices = cx
                .background_executor()
                .spawn(async { crate::iptv::record::tick_scheduler() })
                .await;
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
            palette_open: false,
            palette_input,
            palette_selected: 0,
            playlist_label: String::new(),
            has_enabled_playlist: false,
            last_titlebar_sig: init_tb_sig,
            _palette_sub,
            _player_sub,
            _sched_task,
        }
    }

    /// Called once background SQLite initialization completes after `open_window`.
    pub fn on_db_ready(&mut self, cx: &mut Context<Self>) {
        self.tv_sidebar.update(cx, |sb, cx| sb.reload_async(cx));
        cx.spawn(async move |this, cx| {
            let (enabled, startup_ch) = cx
                .background_executor()
                .spawn(async {
                    let enabled: Vec<_> = iptv_store::list_sources()
                        .into_iter()
                        .filter(|s| s.enabled)
                        .collect();
                    let startup_ch = iptv_store::startup_channel();
                    (enabled, startup_ch)
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.has_enabled_playlist = !enabled.is_empty();
                app.playlist_label = match enabled.len() {
                    0 => String::new(),
                    1 => enabled[0].name.clone(),
                    n => format!("{} +{}", enabled[0].name, n - 1),
                };
                if player(cx).read(cx).current.is_none()
                    && let Some(ch) = startup_ch
                {
                    play_channel_with_history(ch, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn refresh_playlist_summary(&mut self) {
        let enabled: Vec<_> = iptv_store::list_sources()
            .into_iter()
            .filter(|s| s.enabled)
            .collect();
        self.has_enabled_playlist = !enabled.is_empty();
        self.playlist_label = match enabled.len() {
            0 => String::new(),
            1 => enabled[0].name.clone(),
            n => format!("{} +{}", enabled[0].name, n - 1),
        };
    }

    pub(crate) fn palette_query(&self, cx: &App) -> String {
        if !self.palette_open {
            return String::new();
        }
        self.palette_input.read(cx).value().to_string()
    }

    fn open_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.palette_open = true;
        self.palette_selected = 0;
        self.palette_input
            .update(cx, |inp, cx| inp.set_value("", window, cx));
        let fh = self.palette_input.read(cx).focus_handle(cx);
        window.focus(&fh, cx);
        cx.notify();
    }

    fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.palette_open {
            return;
        }
        self.palette_open = false;
        self.palette_selected = 0;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn palette_entries(&self, cx: &App) -> Vec<PaletteEntry> {
        let raw_q = self.palette_input.read(cx).value();
        let q = fold_vietnamese(raw_q.trim());
        let channels = self.tv_sidebar.read(cx).channels();
        let mut entries = Vec::with_capacity(12);

        let max_channels = if q.is_empty() { 6 } else { 9 };
        for ch in channels {
            if entries.len() >= max_channels {
                break;
            }
            if q.is_empty()
                || fold_vietnamese(&ch.name).contains(&q)
                || fold_vietnamese(&ch.group_name).contains(&q)
                || ch.number.to_string().contains(&q)
            {
                entries.push(PaletteEntry::Channel(Box::new(ch.clone())));
            }
        }

        for &(id, icon, title, shortcut) in PALETTE_COMMANDS {
            if entries.len() >= 12 {
                break;
            }
            let localized = t(title);
            if q.is_empty()
                || fold_vietnamese(title).contains(&q)
                || fold_vietnamese(localized).contains(&q)
            {
                entries.push(PaletteEntry::Command {
                    id,
                    icon,
                    title,
                    shortcut,
                });
            }
        }
        entries
    }

    fn execute_palette_entry(
        &mut self,
        entry: PaletteEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_palette(window, cx);
        match entry {
            PaletteEntry::Channel(ch) => {
                if self.route != Route::Tv {
                    self.go(Route::Tv, window, cx);
                }
                play_channel_with_history(*ch, cx);
            }
            PaletteEntry::Command { id, .. } => match id {
                "cmd-tv" => self.go(Route::Tv, window, cx),
                "cmd-sources" => self.go(Route::Sources, window, cx),
                "cmd-epg" => self.go(Route::Epg, window, cx),
                "cmd-settings" => self.go(Route::Settings, window, cx),
                "cmd-epg-drawer" => {
                    let next = {
                        let ui = cx.default_global::<UiState>();
                        ui.epg_panel_open = !ui.epg_panel_open;
                        ui.epg_panel_open
                    };
                    store::update_settings(|s| s.show_epg_panel = next);
                    if next {
                        if self.route != Route::Tv {
                            self.go(Route::Tv, window, cx);
                        }
                        self.epg_panel.read(cx).scroll_to_live();
                    }
                    cx.notify();
                }
                "cmd-sidebar" => {
                    let ui = cx.default_global::<UiState>();
                    ui.sidebar_open = !ui.sidebar_open;
                    if ui.sidebar_open && self.route != Route::Tv {
                        self.go(Route::Tv, window, cx);
                    }
                    cx.notify();
                }
                "cmd-stats" => {
                    if self.route != Route::Tv {
                        self.go(Route::Tv, window, cx);
                    }
                    player(cx).update(cx, |pl, cx| {
                        pl.show_stats = !pl.show_stats;
                        cx.notify();
                    });
                }
                "cmd-compact" => self.toggle_compact_self(cx),
                "cmd-pip" => pip::toggle(cx),
                "cmd-preset-obsidian" => set_ui_preset(UiPreset::Obsidian, window, cx),
                "cmd-preset-glass" => set_ui_preset(UiPreset::Glass, window, cx),
                "cmd-preset-matte" => set_ui_preset(UiPreset::Matte, window, cx),
                "cmd-preset-tiling" => set_ui_preset(UiPreset::Tiling, window, cx),
                _ => {}
            },
        }
    }

    fn execute_selected_palette_item(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let entries = self.palette_entries(cx);
        if entries.is_empty() {
            self.close_palette(window, cx);
            return;
        }
        let idx = self.palette_selected.min(entries.len() - 1);
        self.execute_palette_entry(entries[idx].clone(), window, cx);
    }

    pub(crate) fn render_command_palette(
        &self,
        app_entity: Entity<AppView>,
        cx: &App,
    ) -> Stateful<Div> {
        let p = pal(cx);
        let entries = self.palette_entries(cx);
        let selected = if entries.is_empty() {
            0
        } else {
            self.palette_selected.min(entries.len() - 1)
        };
        let app_close = app_entity.clone();
        let input = self.palette_input.clone();

        div()
            .id("cmd-palette-backdrop")
            .absolute()
            .inset_0()
            .bg(hsla(0., 0., 0., 0.70))
            .flex()
            .justify_center()
            .items_start()
            .pt(px(84.))
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                cx.stop_propagation();
                app_close.update(cx, |a, cx| a.close_palette(window, cx));
            })
            .child(
                div()
                    .id("cmd-palette-modal")
                    .w(px(560.))
                    .max_w(relative(0.92))
                    .rounded(px(10.))
                    .bg(p.surface)
                    .border_1()
                    .border_color(p.border_strong)
                    .shadow_2xl()
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    // Search header
                    .child(
                        div()
                            .px(px(12.))
                            .py(px(10.))
                            .border_b_1()
                            .border_color(p.border)
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(icon("search").size(px(15.)).text_color(p.accent))
                            .child(div().flex_1().min_w_0().child(Input::new(&input)))
                            .child(
                                div()
                                    .px(px(6.))
                                    .py(px(2.))
                                    .rounded(px(4.))
                                    .bg(p.surface2)
                                    .border_1()
                                    .border_color(p.border)
                                    .font_family(MONO_FONT)
                                    .text_size(px(10.))
                                    .text_color(p.text3)
                                    .child("ESC"),
                            ),
                    )
                    // Results list
                    .child(if entries.is_empty() {
                        div()
                            .py(px(28.))
                            .px(px(16.))
                            .text_center()
                            .text_size(px(12.5))
                            .text_color(p.text3)
                            .child(t("No matching channels or commands").to_string())
                            .into_any_element()
                    } else {
                        div()
                            .id("cmd-palette-list")
                            .max_h(px(380.))
                            .overflow_y_scroll()
                            .p(px(8.))
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .children(entries.into_iter().enumerate().map(|(i, entry)| {
                                let is_sel = i == selected;
                                let app_exec = app_entity.clone();
                                let entry_exec = entry.clone();
                                let row = div()
                                    .id(SharedString::from(format!("pal-item-{i}")))
                                    .px(px(10.))
                                    .py(px(8.))
                                    .rounded(px(8.))
                                    .cursor_pointer()
                                    .border_1()
                                    .when(is_sel, |d| {
                                        d.bg(p.accent.opacity(0.15))
                                            .border_color(p.border_active)
                                    })
                                    .when(!is_sel, |d| {
                                        d.border_color(transparent_black())
                                            .hover(move |s| s.bg(p.hover))
                                    })
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(10.))
                                    .on_click(move |_, window, cx| {
                                        let chosen = entry_exec.clone();
                                        app_exec.update(cx, |a, cx| {
                                            a.execute_palette_entry(chosen, window, cx);
                                        });
                                    });

                                match entry {
                                    PaletteEntry::Channel(ch) => row
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(8.))
                                                .min_w_0()
                                                .flex_1()
                                                .child(
                                                    div()
                                                        .px(px(6.))
                                                        .py(px(2.))
                                                        .rounded(px(4.))
                                                        .bg(p.bg)
                                                        .border_1()
                                                        .border_color(p.border)
                                                        .font_family(MONO_FONT)
                                                        .text_size(px(10.))
                                                        .text_color(if is_sel {
                                                            p.accent
                                                        } else {
                                                            p.text3
                                                        })
                                                        .child(format!("#{}", ch.number)),
                                                )
                                                .child(
                                                    div()
                                                        .text_size(px(12.5))
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(if is_sel {
                                                            white()
                                                        } else {
                                                            p.text
                                                        })
                                                        .truncate()
                                                        .child(ch.name),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(11.))
                                                .text_color(p.text3)
                                                .truncate()
                                                .max_w(px(140.))
                                                .child(ch.group_name),
                                        ),
                                    PaletteEntry::Command {
                                        icon: ic,
                                        title,
                                        shortcut,
                                        ..
                                    } => row
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(8.))
                                                .min_w_0()
                                                .child(
                                                    icon(ic).size(px(14.)).text_color(if is_sel {
                                                        p.accent
                                                    } else {
                                                        p.text2
                                                    }),
                                                )
                                                .child(
                                                    div()
                                                        .text_size(px(12.5))
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(if is_sel {
                                                            white()
                                                        } else {
                                                            p.text
                                                        })
                                                        .child(t(title).to_string()),
                                                ),
                                        )
                                        .when(!shortcut.is_empty(), |d| {
                                            d.child(
                                                div()
                                                    .px(px(5.))
                                                    .py(px(1.))
                                                    .rounded(px(4.))
                                                    .bg(p.bg)
                                                    .border_1()
                                                    .border_color(p.border)
                                                    .font_family(MONO_FONT)
                                                    .text_size(px(10.))
                                                    .text_color(p.text3)
                                                    .child(shortcut),
                                            )
                                        }),
                                }
                            }))
                            .into_any_element()
                    }),
            )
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
        let m = &ev.keystroke.modifiers;
        // Global Command Palette toggle (Ctrl+K / Cmd+K) on every route
        if (m.control || m.platform)
            && !m.alt
            && !m.shift
            && ev.keystroke.key.eq_ignore_ascii_case("k")
        {
            if self.palette_open {
                self.close_palette(window, cx);
            } else {
                self.open_palette(window, cx);
            }
            cx.stop_propagation();
            return;
        }

        if self.palette_open {
            if ev.keystroke.key.eq_ignore_ascii_case("escape") {
                self.close_palette(window, cx);
                cx.stop_propagation();
                return;
            }
            let len = self.palette_entries(cx).len();
            if len > 0 {
                if ev.keystroke.key.eq_ignore_ascii_case("down") {
                    self.palette_selected = (self.palette_selected + 1) % len;
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
                if ev.keystroke.key.eq_ignore_ascii_case("up") {
                    self.palette_selected = (self.palette_selected + len - 1) % len;
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
                if ev.keystroke.key.eq_ignore_ascii_case("enter")
                    || ev.keystroke.key.eq_ignore_ascii_case("return")
                {
                    self.execute_selected_palette_item(window, cx);
                    cx.stop_propagation();
                    return;
                }
            }
            return;
        }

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

        // Concept 5 (Tiling Minimal): Vim j/k channel stepping and Tab pane focus cycling
        if plain && !m.shift && pal(cx).preset == UiPreset::Tiling {
            if ev.keystroke.key.eq_ignore_ascii_case("tab") {
                let ui = cx.default_global::<UiState>();
                ui.tiling_focus = (ui.tiling_focus + 1) % 3;
                cx.notify();
                cx.stop_propagation();
                return;
            }
            if ev.keystroke.key.eq_ignore_ascii_case("j") {
                self.step_channel(1, cx);
                cx.stop_propagation();
                return;
            }
            if ev.keystroke.key.eq_ignore_ascii_case("k") {
                self.step_channel(-1, cx);
                cx.stop_propagation();
                return;
            }
        }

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
                let pl = player(cx);
                let vf = pl.read(cx).video_frame.clone();
                vf.update(cx, |_, cx| cx.notify());
                pl.update(cx, |_, cx| cx.notify());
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
        let vw = f32::from(window.viewport_size().width);
        let wide = vw >= 1220.0;
        let medium = vw >= 940.0;
        let compact_w = vw < 760.0;
        let tiny_w = vw < 580.0;
        let (show_stats, active_title, active_spec, is_recording, is_paused) = {
            let pl = player(cx).read(cx);
            let title = pl.current.as_ref().map(|c| c.title.clone());
            let spec = if pl.video_size.1 > 0.0 {
                if pl.fps > 1.0 {
                    Some(format!("{:.0}p{:.0}", pl.video_size.1, pl.fps))
                } else {
                    Some(format!("{:.0}p", pl.video_size.1))
                }
            } else {
                None
            };
            (pl.show_stats, title, spec, pl.is_recording(), pl.paused)
        };
        let playlist_text = if self.playlist_label.is_empty() {
            t("Playlists").to_string()
        } else {
            self.playlist_label.clone()
        };

        let active_layout_label = {
            let snap = store::settings_snapshot();
            snap.active_custom_layout_ref()
                .map(|l| l.name.clone())
                .unwrap_or_else(|| p.preset.short_label().to_string())
        };

        let preset_switcher = div()
            .id("preset-cycle-pill")
            .h(if p.preset == UiPreset::Tiling {
                px(22.)
            } else {
                px(28.)
            })
            .max_w(px(140.))
            .px(px(8.))
            .rounded(p.layout.btn_radius)
            .bg(p.surface2)
            .border_1()
            .border_color(p.border)
            .hover(move |s| s.bg(p.hover).border_color(p.border_strong))
            .cursor_pointer()
            .flex()
            .items_center()
            .gap(px(5.))
            .child(div().size(px(6.)).flex_none().rounded_full().bg(p.accent))
            .child(
                div()
                    .font_family(MONO_FONT)
                    .text_size(px(10.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(p.text)
                    .truncate()
                    .child(active_layout_label),
            )
            .on_click(move |_, window, cx| {
                cycle_ui_layout(window, cx);
            });

        let bar = match p.preset {
            // Concept 5: 32px JetBrains Mono Tiling WM Status Strip
            UiPreset::Tiling => div()
                .id("titlebar")
                .h(px(32.))
                .w_full()
                .px(px(10.))
                .bg(p.surface)
                .rounded(px(6.))
                .border_1()
                .border_color(p.border)
                .overflow_hidden()
                .font_family(MONO_FONT)
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(if compact_w { 4. } else { 8. }))
                        .flex_none()
                        .child(
                            div()
                                .id("brand-home")
                                .cursor_pointer()
                                .text_size(px(11.))
                                .font_weight(FontWeight::BOLD)
                                .text_color(p.accent)
                                .child(if medium {
                                    "[STREAMTV::WM] ws:1"
                                } else {
                                    "[STV]"
                                })
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.go(Route::Tv, window, cx);
                                })),
                        )
                        .child(wm_route_chip("wm-tv", "[TV]", self.route == Route::Tv, cx).on_click(
                            cx.listener(|this, _, window, cx| this.go(Route::Tv, window, cx)),
                        ))
                        .child(wm_route_chip("wm-mgr", "[MGR]", self.route == Route::Epg, cx).on_click(
                            cx.listener(|this, _, window, cx| this.go(Route::Epg, window, cx)),
                        ))
                        .child(wm_route_chip("wm-src", "[SRC]", self.route == Route::Sources, cx).on_click(
                            cx.listener(|this, _, window, cx| this.go(Route::Sources, window, cx)),
                        ))
                        .child(wm_route_chip("wm-cfg", "[CFG]", self.route == Route::Settings, cx).on_click(
                            cx.listener(|this, _, window, cx| this.go(Route::Settings, window, cx)),
                        )),
                )
                .when(!tiny_w, |bar| {
                    bar.child(
                        div()
                            .id("cmd-palette-trigger")
                            .flex_1()
                            .min_w_0()
                            .max_w(px(320.))
                            .h(px(22.))
                            .px(px(8.))
                            .rounded(px(4.))
                            .bg(p.bg)
                            .border_1()
                            .border_color(p.border)
                            .hover(move |s| s.border_color(p.accent))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.))
                            .text_size(px(10.5))
                            .text_color(p.text3)
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .child(if compact_w {
                                        "Ctrl+K".to_string()
                                    } else {
                                        t("Search channels or commands…").to_string()
                                    }),
                            )
                            .when(!compact_w, |d| d.child(div().flex_none().child("Ctrl+K")))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_palette(window, cx);
                            })),
                    )
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .flex_none()
                        .when(!tiny_w, |d| d.child(preset_switcher))
                        // Catppuccin / Tokyo Night quick switcher
                        .when(!compact_w, |d| {
                            d.child(
                                div()
                                    .id("tiling-pal-toggle")
                                    .h(px(22.))
                                    .px(px(7.))
                                    .rounded(px(4.))
                                    .bg(p.surface2)
                                    .border_1()
                                    .border_color(p.border)
                                    .hover(move |s| s.border_color(p.accent))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .text_size(px(10.))
                                    .text_color(p.accent)
                                    .child(p.tiling_palette.label())
                                    .on_click(move |_, window, cx| {
                                        let next = match p.tiling_palette {
                                            TilingPalette::Catppuccin => TilingPalette::TokyoNight,
                                            TilingPalette::TokyoNight => TilingPalette::Catppuccin,
                                        };
                                        set_tiling_palette(next, window, cx);
                                    }),
                            )
                        })
                        .child(
                            div()
                                .id("win-min")
                                .px(px(5.))
                                .py(px(2.))
                                .rounded(px(4.))
                                .cursor_pointer()
                                .text_size(px(11.))
                                .text_color(p.text2)
                                .hover(move |s| s.bg(p.hover).text_color(p.text))
                                .child("—")
                                .on_click(|_, window, cx| {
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
                            div()
                                .id("win-max")
                                .px(px(5.))
                                .py(px(2.))
                                .rounded(px(4.))
                                .cursor_pointer()
                                .text_size(px(11.))
                                .text_color(p.text2)
                                .hover(move |s| s.bg(p.hover).text_color(p.text))
                                .child("□")
                                .on_click(|_, window, _| window.zoom_window()),
                        )
                        .child(
                            div()
                                .id("win-close")
                                .px(px(6.))
                                .py(px(2.))
                                .rounded(px(4.))
                                .cursor_pointer()
                                .text_size(px(11.))
                                .text_color(p.status_rec)
                                .hover(move |s| s.bg(p.status_rec).text_color(white()))
                                .child("×")
                                .on_click(|_, window, _| window.remove_window()),
                        ),
                ),

            // Concept 4: 40px Soft Matte / Linear Breadcrumb Header
            UiPreset::Matte => div()
                .id("titlebar")
                .h(px(40.))
                .w_full()
                .px(px(10.))
                .bg(p.surface)
                .border_b_1()
                .border_color(p.border)
                .overflow_hidden()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(if compact_w { 6. } else { 10. }))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .min_w_0()
                        .child(
                            titlebar_toggle(
                                "toggle-sidebar",
                                "panel-left",
                                ui.sidebar_open && self.route == Route::Tv,
                                cx,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                let ui = cx.default_global::<UiState>();
                                ui.sidebar_open = !ui.sidebar_open;
                                if this.route != Route::Tv {
                                    this.route = Route::Tv;
                                }
                                cx.notify();
                            })),
                        )
                        .child(
                            div()
                                .id("brand-home")
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .flex_none()
                                .cursor_pointer()
                                .child(brand_mark(cx))
                                .when(!compact_w, |d| {
                                    d.child(
                                        div()
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(p.text2)
                                            .child("StreamTV"),
                                    )
                                })
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.go(Route::Tv, window, cx);
                                })),
                        )
                        .when(medium, |row| {
                            row.when_some(active_title, |row, ch_title| {
                                row.child(div().text_size(px(12.)).text_color(p.text3).child("/"))
                                    .child(
                                        div()
                                            .max_w(px(180.))
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(p.text)
                                            .truncate()
                                            .child(ch_title),
                                    )
                            })
                            .when(wide, |row| {
                                row.when_some(active_spec, |row, spec| {
                                    row.child(
                                        div()
                                            .flex_none()
                                            .px(px(6.))
                                            .py(px(1.))
                                            .rounded(px(4.))
                                            .bg(p.surface2)
                                            .border_1()
                                            .border_color(p.border)
                                            .font_family(MONO_FONT)
                                            .text_size(px(10.))
                                            .text_color(p.accent)
                                            .child(spec),
                                    )
                                })
                            })
                        }),
                )
                .child(if compact_w {
                    titlebar_toggle("cmd-palette-trigger", "search", self.palette_open, cx)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_palette(window, cx);
                        }))
                        .into_any_element()
                } else {
                    div()
                        .id("cmd-palette-trigger")
                        .flex_1()
                        .min_w_0()
                        .max_w(px(300.))
                        .h(px(28.))
                        .px(px(10.))
                        .rounded(px(6.))
                        .bg(p.bg)
                        .border_1()
                        .border_color(p.border)
                        .hover(move |s| s.border_color(p.border_strong))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(6.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .min_w_0()
                                .child(icon("search").size(px(13.)).text_color(p.text3))
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(p.text3)
                                        .truncate()
                                        .child(t("Search channels or commands…").to_string()),
                                ),
                        )
                        .when(medium, |d| {
                            d.child(
                                div()
                                    .flex_none()
                                    .font_family(MONO_FONT)
                                    .text_size(px(10.))
                                    .text_color(p.text3)
                                    .child("Ctrl+K"),
                            )
                        })
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_palette(window, cx);
                        }))
                        .into_any_element()
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(if compact_w { 3. } else { 5. }))
                        .flex_none()
                        .when(!tiny_w, |d| d.child(preset_switcher))
                        // Matte REC pill + Indigo Play/Pause button
                        .when(!tiny_w, |d| {
                            d.child(
                                div()
                                    .id("matte-tb-rec")
                                    .h(px(28.))
                                    .px(px(if compact_w { 7. } else { 9. }))
                                    .rounded(px(6.))
                                    .bg(if is_recording {
                                        p.status_rec.opacity(0.22)
                                    } else {
                                        p.surface2
                                    })
                                    .border_1()
                                    .border_color(if is_recording {
                                        p.status_rec.opacity(0.55)
                                    } else {
                                        p.border
                                    })
                                    .hover(move |s| s.bg(p.hover))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .gap(px(5.))
                                    .child(div().size(px(6.)).rounded_full().bg(p.status_rec))
                                    .when(!compact_w, |r| {
                                        r.child(
                                            div()
                                                .font_family(MONO_FONT)
                                                .text_size(px(10.5))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(p.text)
                                                .child("REC"),
                                        )
                                    })
                                    .on_click(|_, _, cx| {
                                        player(cx).update(cx, |pl, cx| pl.toggle_recording(cx));
                                    }),
                            )
                        })
                        .child(
                            div()
                                .id("matte-tb-play")
                                .h(px(28.))
                                .px(px(10.))
                                .rounded(px(6.))
                                .bg(p.accent)
                                .hover(move |s| s.bg(p.accent_secondary))
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .gap(px(5.))
                                .child(
                                    icon(if is_paused { "play-fill" } else { "pause-fill" })
                                        .size(px(12.))
                                        .text_color(white()),
                                )
                                .on_click(|_, _, cx| {
                                    player(cx).update(cx, |pl, cx| pl.toggle_pause(cx));
                                }),
                        )
                        .when(!tiny_w, |d| {
                            d.child(
                                titlebar_toggle(
                                    "nav-sources",
                                    "plus",
                                    self.route == Route::Sources,
                                    cx,
                                )
                                .on_click(cx.listener(|this, _, window, cx| {
                                    let next = if this.route == Route::Sources {
                                        Route::Tv
                                    } else {
                                        Route::Sources
                                    };
                                    this.go(next, window, cx);
                                })),
                            )
                            .child(
                                titlebar_toggle(
                                    "nav-epg",
                                    "sliders-horizontal",
                                    self.route == Route::Epg,
                                    cx,
                                )
                                .on_click(cx.listener(|this, _, window, cx| {
                                    let next = if this.route == Route::Epg {
                                        Route::Tv
                                    } else {
                                        Route::Epg
                                    };
                                    this.go(next, window, cx);
                                })),
                            )
                        })
                        .child(
                            titlebar_toggle(
                                "toggle-epg-panel",
                                "panel-right",
                                ui.epg_panel_open && self.route == Route::Tv,
                                cx,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                let next = {
                                    let ui = cx.default_global::<UiState>();
                                    ui.epg_panel_open = !ui.epg_panel_open;
                                    ui.epg_panel_open
                                };
                                store::update_settings(|s| s.show_epg_panel = next);
                                if next && this.route != Route::Tv {
                                    this.route = Route::Tv;
                                }
                                cx.notify();
                            })),
                        )
                        .child(
                            titlebar_toggle("nav-settings", "settings", self.route == Route::Settings, cx)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    let next = if this.route == Route::Settings {
                                        Route::Tv
                                    } else {
                                        Route::Settings
                                    };
                                    this.go(next, window, cx);
                                })),
                        )
                        .child(div().w(px(1.)).h(px(16.)).bg(p.border).mx(px(2.)))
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
                                .group("win-close-btn")
                                .flex()
                                .flex_none()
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
                                        .group_hover("win-close-btn", |s| s.text_color(white())),
                                )
                                .on_click(|_, window, _| window.remove_window()),
                        ),
                ),

            // Concept 1 (Obsidian 40px docked) & Concept 2 (Flat Glassmorphism 48px floating rounded 16px)
            UiPreset::Obsidian | UiPreset::Glass => {
                let is_glass = p.preset == UiPreset::Glass;
                div()
                    .id("titlebar")
                    .h(p.layout.titlebar_h)
                    .w_full()
                    .px(px(if is_glass { 12. } else { 8. }))
                    .bg(p.surface)
                    .overflow_hidden()
                    .when(is_glass, |d| {
                        d.rounded(px(16.))
                            .border_1()
                            .border_color(p.border_strong)
                            .shadow_md()
                    })
                    .when(!is_glass, |d| d.border_b_1().border_color(p.border))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(if compact_w { 4. } else { 8. }))
                    // Left Cluster
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(if compact_w { 4. } else { 6. }))
                            .flex_none()
                            .child(
                                div()
                                    .id("brand-home")
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .px(px(4.))
                                    .cursor_pointer()
                                    .child(brand_mark(cx))
                                    .when(medium, |d| {
                                        d.child(if is_glass {
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(6.))
                                                .child(
                                                    div()
                                                        .text_size(px(13.))
                                                        .font_weight(FontWeight::BOLD)
                                                        .text_color(p.text)
                                                        .child("StreamTV"),
                                                )
                                                .when(wide, |b| {
                                                    b.child(
                                                        div()
                                                            .px(px(7.))
                                                            .py(px(1.))
                                                            .rounded_full()
                                                            .bg(p.accent.opacity(0.14))
                                                            .border_1()
                                                            .border_color(p.border_active)
                                                            .font_family(MONO_FONT)
                                                            .text_size(px(9.5))
                                                            .text_color(p.accent)
                                                            .child("GPUI · Vulkan"),
                                                    )
                                                })
                                                .into_any_element()
                                        } else {
                                            wordmark(cx).into_any_element()
                                        })
                                    })
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.go(Route::Tv, window, cx);
                                    })),
                            )
                            .child(
                                titlebar_toggle(
                                    "toggle-sidebar",
                                    "panel-left",
                                    ui.sidebar_open && self.route == Route::Tv,
                                    cx,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let ui = cx.default_global::<UiState>();
                                    ui.sidebar_open = !ui.sidebar_open;
                                    if this.route != Route::Tv {
                                        this.route = Route::Tv;
                                    }
                                    cx.notify();
                                })),
                            )
                            .when(medium, |left| {
                                left.child(
                                    div()
                                        .id("playlist-selector")
                                        .h(px(28.))
                                        .max_w(px(if wide { 175. } else { 130. }))
                                        .px(px(10.))
                                        .rounded(p.layout.btn_radius)
                                        .bg(p.surface2)
                                        .border_1()
                                        .border_color(if self.route == Route::Sources {
                                            p.border_active
                                        } else {
                                            p.border
                                        })
                                        .hover(move |s| s.bg(p.hover).border_color(p.border_strong))
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.))
                                        .child(
                                            div()
                                                .size(px(6.))
                                                .flex_none()
                                                .rounded_full()
                                                .bg(if self.has_enabled_playlist {
                                                    p.status_live
                                                } else {
                                                    p.text3
                                                }),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(12.))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(p.text)
                                                .truncate()
                                                .child(playlist_text),
                                        )
                                        .child(icon("chevron-down").size(px(12.)).text_color(p.text3))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            let next = if this.route == Route::Sources {
                                                Route::Tv
                                            } else {
                                                Route::Sources
                                            };
                                            this.go(next, window, cx);
                                        })),
                                )
                            }),
                    )
                    // Center Cluster: Command Palette Trigger (collapses to icon button on narrow windows)
                    .child(if compact_w {
                        titlebar_toggle("cmd-palette-trigger", "search", self.palette_open, cx)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_palette(window, cx);
                            }))
                            .into_any_element()
                    } else {
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .justify_center()
                            .child(
                                div()
                                    .id("cmd-palette-trigger")
                                    .w_full()
                                    .max_w(px(if is_glass { 360. } else { 400. }))
                                    .h(px(28.))
                                    .px(px(10.))
                                    .rounded(p.layout.btn_radius)
                                    .bg(if is_glass { p.surface2 } else { p.bg })
                                    .border_1()
                                    .border_color(if self.palette_open {
                                        p.border_active
                                    } else {
                                        p.border
                                    })
                                    .hover(move |s| s.border_color(p.border_strong))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(8.))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.))
                                            .min_w_0()
                                            .child(icon("search").size(px(13.)).text_color(p.text3))
                                            .child(
                                                div()
                                                    .text_size(px(12.))
                                                    .text_color(p.text3)
                                                    .truncate()
                                                    .child(
                                                        t("Search channels or commands…")
                                                            .to_string(),
                                                    ),
                                            ),
                                    )
                                    .when(medium, |d| {
                                        d.child(
                                            div()
                                                .flex_none()
                                                .px(px(5.))
                                                .py(px(1.))
                                                .rounded(px(4.))
                                                .bg(p.surface2)
                                                .border_1()
                                                .border_color(p.border)
                                                .font_family(MONO_FONT)
                                                .text_size(px(10.))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(p.text3)
                                                .child("Ctrl+K"),
                                        )
                                    })
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.open_palette(window, cx);
                                    })),
                            )
                            .into_any_element()
                    })
                    // Right Cluster
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(if compact_w { 2. } else { 4. }))
                            .flex_none()
                            // Concept 2: Inline Glass Tint switcher (only on wide windows; also in Settings)
                            .when(is_glass && wide, |row| {
                                row.child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .p(px(2.))
                                        .rounded_full()
                                        .bg(p.surface2)
                                        .border_1()
                                        .border_color(p.border)
                                        .children(GlassTint::ALL.iter().copied().map(|tint| {
                                            let active = p.glass_tint == tint;
                                            div()
                                                .id(SharedString::from(format!(
                                                    "glass-tint-{}",
                                                    tint.id()
                                                )))
                                                .px(px(7.))
                                                .py(px(2.))
                                                .rounded_full()
                                                .cursor_pointer()
                                                .font_family(MONO_FONT)
                                                .text_size(px(9.5))
                                                .when(active, |d| {
                                                    d.bg(p.accent.opacity(0.20))
                                                        .text_color(p.accent)
                                                })
                                                .when(!active, |d| {
                                                    d.text_color(p.text3)
                                                        .hover(move |s| s.text_color(p.text))
                                                })
                                                .child(tint.label())
                                                .on_click(move |_, window, cx| {
                                                    set_glass_tint(tint, window, cx);
                                                })
                                        })),
                                )
                            })
                            .when(!tiny_w, |row| row.child(preset_switcher))
                            .child(
                                div()
                                    .id("btn-add-playlist")
                                    .h(px(28.))
                                    .px(px(if wide { 10. } else { 7. }))
                                    .rounded(p.layout.btn_radius)
                                    .bg(p.accent.opacity(0.12))
                                    .border_1()
                                    .border_color(p.accent.opacity(0.30))
                                    .hover(move |s| {
                                        s.bg(p.accent.opacity(0.20))
                                            .border_color(p.accent.opacity(0.50))
                                    })
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .gap(px(5.))
                                    .child(icon("plus").size(px(13.)).text_color(p.accent))
                                    .when(wide, |d| {
                                        d.child(
                                            div()
                                                .text_size(px(12.))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(p.accent)
                                                .child(t("Add playlist").to_string()),
                                        )
                                    })
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.go(Route::Sources, window, cx);
                                    })),
                            )
                            .child(
                                titlebar_toggle(
                                    "nav-epg",
                                    "sliders-horizontal",
                                    self.route == Route::Epg,
                                    cx,
                                )
                                .on_click(cx.listener(|this, _, window, cx| {
                                    let next = if this.route == Route::Epg {
                                        Route::Tv
                                    } else {
                                        Route::Epg
                                    };
                                    this.go(next, window, cx);
                                })),
                            )
                            .when(!compact_w, |row| {
                                row.child(
                                    titlebar_toggle(
                                        "toggle-stats",
                                        "activity",
                                        show_stats && self.route == Route::Tv,
                                        cx,
                                    )
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        if this.route != Route::Tv {
                                            this.go(Route::Tv, window, cx);
                                        }
                                        player(cx).update(cx, |pl, cx| {
                                            pl.show_stats = !pl.show_stats;
                                            cx.notify();
                                        });
                                    })),
                                )
                            })
                            .child(
                                titlebar_toggle(
                                    "toggle-epg-panel",
                                    "panel-right",
                                    ui.epg_panel_open && self.route == Route::Tv,
                                    cx,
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
                            .when(!compact_w, |row| {
                                row.child(
                                    titlebar_toggle("win-pin", "pin", ui.always_on_top, cx)
                                        .on_click(|_, window, cx| {
                                            toggle_always_on_top(window, cx);
                                        }),
                                )
                                .child(
                                    titlebar_toggle(
                                        "win-pip",
                                        "picture-in-picture",
                                        pip::is_open(cx),
                                        cx,
                                    )
                                    .on_click(|_, _, cx| {
                                        pip::toggle(cx);
                                    }),
                                )
                            })
                            .child(
                                titlebar_toggle(
                                    "nav-settings",
                                    "settings",
                                    self.route == Route::Settings,
                                    cx,
                                )
                                .on_click(cx.listener(|this, _, window, cx| {
                                    let next = if this.route == Route::Settings {
                                        Route::Tv
                                    } else {
                                        Route::Settings
                                    };
                                    this.go(next, window, cx);
                                })),
                            )
                            .child(div().w(px(1.)).h(px(16.)).bg(p.border).mx(px(4.)))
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
                                    .group("win-close-btn")
                                    .flex()
                                    .flex_none()
                                    .items_center()
                                    .justify_center()
                                    .size(px(28.))
                                    .rounded(p.layout.btn_radius)
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(p.status_rec))
                                    .child(
                                        icon("x")
                                            .size(px(14.))
                                            .text_color(p.text2)
                                            .group_hover("win-close-btn", |s| s.text_color(white())),
                                    )
                                    .on_click(|_, window, _| {
                                        window.remove_window();
                                    }),
                            ),
                    )
            }
        };

        #[cfg(any(target_os = "linux", target_os = "windows"))]
        let wrapped = topbar_drag::wrap(bar, window, cx);
        #[cfg(not(any(target_os = "linux", target_os = "windows")))]
        let wrapped = div().child(bar);

        if p.layout.floating_glass {
            div().w_full().px(px(12.)).pt(px(12.)).child(wrapped)
        } else if p.layout.tiling_wm {
            div().w_full().px(px(8.)).pt(px(8.)).child(wrapped)
        } else {
            wrapped
        }
    }

    fn render_tv_body(&self, cx: &mut Context<Self>) -> Div {
        let p = pal(cx);
        let ui = *cx.global::<UiState>();
        let show_sidebar = ui.sidebar_open && !ui.fullscreen && !ui.compact;
        let show_epg = ui.epg_panel_open && !ui.fullscreen && !ui.compact;
        let side_right = store::settings_snapshot().sidebar_side == "right";

        match p.preset {
            // Concept 5: Tiling Minimal (75% Left Video Pane + 25% Right Stacked Channels 60% / EPG 40%, 8px gaps)
            UiPreset::Tiling => {
                let video_pane = div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .rounded(px(6.))
                    .overflow_hidden()
                    .bg(black())
                    .border(px(1.5))
                    .border_color(if ui.tiling_focus == 0 {
                        p.accent
                    } else {
                        p.border
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|_, _, _, cx| {
                            cx.default_global::<UiState>().tiling_focus = 0;
                            cx.notify();
                        }),
                    )
                    .child(slot::player_slot(cx));

                let mut row = div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .p(px(8.))
                    .gap(px(8.))
                    .flex()
                    .child(video_pane);

                if show_sidebar || show_epg {
                    let right_stack = div()
                        .w(px(290.))
                        .flex_none()
                        .h_full()
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .when(show_sidebar, |col| {
                            col.child(
                                div()
                                    .flex_1()
                                    .min_h_0()
                                    .w_full()
                                    .rounded(px(6.))
                                    .overflow_hidden()
                                    .border(px(1.5))
                                    .border_color(if ui.tiling_focus == 1 {
                                        p.accent
                                    } else {
                                        p.border
                                    })
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|_, _, _, cx| {
                                            cx.default_global::<UiState>().tiling_focus = 1;
                                            cx.notify();
                                        }),
                                    )
                                    .child(self.tv_sidebar.clone()),
                            )
                        })
                        .when(show_epg, |col| {
                            col.child(
                                div()
                                    .h(px(240.))
                                    .flex_none()
                                    .w_full()
                                    .rounded(px(6.))
                                    .overflow_hidden()
                                    .border(px(1.5))
                                    .border_color(if ui.tiling_focus == 2 {
                                        p.accent
                                    } else {
                                        p.border
                                    })
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|_, _, _, cx| {
                                            cx.default_global::<UiState>().tiling_focus = 2;
                                            cx.notify();
                                        }),
                                    )
                                    .child(self.epg_panel.clone()),
                            )
                        });
                    row = row.child(right_stack);
                }
                row
            }

            // Concept 4: Soft Matte / Linear (2-Col: Compact Left Sidebar 250px | Right Video + 205px Bottom Horizontal EPG)
            UiPreset::Matte => {
                let video_col = div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .bg(black())
                            .child(slot::player_slot(cx)),
                    )
                    .when(show_epg, |col| col.child(self.epg_panel.clone()));

                let mut row = div().flex_1().min_h_0().w_full().bg(p.bg).flex();
                if show_sidebar && !side_right {
                    row = row.child(self.tv_sidebar.clone()).child(video_col);
                } else if show_sidebar && side_right {
                    row = row.child(video_col).child(self.tv_sidebar.clone());
                } else {
                    row = row.child(video_col);
                }
                row
            }

            // Concept 2: Flat Glassmorphism (12px inset, 12px gaps, 16px rounded floating panes over ambient backdrop)
            UiPreset::Glass => {
                let video_pane = div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .rounded(px(16.))
                    .overflow_hidden()
                    .bg(black())
                    .border_1()
                    .border_color(p.border_strong)
                    .shadow_md()
                    .child(slot::player_slot(cx));

                let mut row = div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .p(px(12.))
                    .gap(px(12.))
                    .flex();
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

            // Concept 1: Obsidian Native (docked 290px | Video | 310px)
            UiPreset::Obsidian => {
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
    }
}

impl Render for AppView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::perf::add(&crate::perf::APP_RENDERS, 1);
        let ui = *cx.global::<UiState>();
        let p = pal(cx);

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
                        render_subpage_frame(page.clone(), &p).into_any_element()
                    } else {
                        div().flex_1().into_any_element()
                    }
                }
                Route::Sources => {
                    if let Some(page) = &self.sources_page {
                        render_subpage_frame(page.clone(), &p).into_any_element()
                    } else {
                        div().flex_1().into_any_element()
                    }
                }
                Route::Settings => {
                    if let Some(page) = &self.settings_page {
                        render_subpage_frame(page.clone(), &p).into_any_element()
                    } else {
                        div().flex_1().into_any_element()
                    }
                }
            })
    }
}

fn render_subpage_frame(page: impl IntoElement, p: &Pal) -> Div {
    match p.preset {
        UiPreset::Glass => div().flex_1().min_h_0().w_full().p(px(12.)).child(
            div()
                .size_full()
                .rounded(px(16.))
                .overflow_hidden()
                .bg(p.bg)
                .border_1()
                .border_color(p.border_strong)
                .shadow_xl()
                .child(page),
        ),
        UiPreset::Tiling => div().flex_1().min_h_0().w_full().p(px(8.)).child(
            div()
                .size_full()
                .rounded(px(6.))
                .overflow_hidden()
                .bg(p.bg)
                .border(px(1.5))
                .border_color(p.border_strong)
                .child(page),
        ),
        UiPreset::Obsidian | UiPreset::Matte => {
            div().flex_1().min_h_0().w_full().bg(p.bg).child(page)
        }
    }
}

fn wm_route_chip(id: &'static str, label: &'static str, active: bool, cx: &App) -> Stateful<Div> {
    let p = pal(cx);
    div()
        .id(id)
        .px(px(6.))
        .py(px(2.))
        .rounded(px(4.))
        .cursor_pointer()
        .text_size(px(10.5))
        .font_weight(if active {
            FontWeight::BOLD
        } else {
            FontWeight::MEDIUM
        })
        .when(active, |d| d.bg(p.accent.opacity(0.18)).text_color(p.accent))
        .when(!active, |d| {
            d.text_color(p.text3)
                .hover(move |s| s.bg(p.hover).text_color(p.text))
        })
        .child(label)
}

fn titlebar_toggle(id: &'static str, icon_name: &'static str, active: bool, cx: &App) -> Stateful<Div> {
    let p = pal(cx);
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(28.))
        .rounded(p.layout.btn_radius)
        .cursor_pointer()
        .border_1()
        .when(active, |d| d.bg(p.surface2).border_color(p.border))
        .when(!active, |d| {
            d.border_color(transparent_black())
                .hover(move |s| s.bg(p.hover))
        })
        .child(
            icon(icon_name)
                .size(px(14.))
                .text_color(if active { p.accent } else { p.text2 }),
        )
}
