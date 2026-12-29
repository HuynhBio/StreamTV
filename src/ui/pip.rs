//! Optimized multi-monitor Picture-in-Picture window for StreamTV:
//! remembers exact position/size/monitor, enforces OS always-on-top, provides compact hover controls
//! (channel up/down, play/pause, mute, mirror switch, 16:9 size presets, pin, return), and stops
//! main-window video repaints while active.
use crate::i18n::{t, tf};
use crate::player::controller::{KeyboardFeedback, Player, player};
use crate::player::view::PlayerView;
use crate::store;
use crate::ui::*;

#[derive(Default)]
pub struct PipWindow(Option<(AnyWindowHandle, Entity<Player>)>);
impl Global for PipWindow {}

/// Whether the PiP window was opened automatically because the main window was minimized
/// (Settings > Player > Automatic picture-in-picture), so restoring the main window closes it
/// again — just like Stream Tube Desktop & Chrome. Manually opened PiP stays open.
#[derive(Default)]
struct AutoOpened(bool);
impl Global for AutoOpened {}

fn auto_opened(cx: &App) -> bool {
    cx.try_global::<AutoOpened>().is_some_and(|a| a.0)
}

#[cfg(windows)]
#[derive(Clone, Copy)]
struct PipResizeDrag {
    edge: ResizeEdge,
    start_x: i32,
    start_y: i32,
    start_left: i32,
    start_top: i32,
    start_right: i32,
    start_bottom: i32,
    min_w: i32,
    min_h: i32,
}

pub struct PipView {
    view: Entity<PlayerView>,
    player: Entity<Player>,
    focus: FocusHandle,
    last_hud_sig: (Option<String>, bool, bool, i32, usize, usize),
    #[cfg(windows)]
    resize_drag: Option<PipResizeDrag>,
    _player_sub: Subscription,
    _bounds: Subscription,
    save_bounds: Option<Task<()>>,
}

fn hud_sig(pl: &Player) -> (Option<String>, bool, bool, i32, usize, usize) {
    (
        pl.current.as_ref().map(|c| c.id.clone()),
        pl.paused,
        pl.muted,
        pl.volume.round() as i32,
        pl.active_stream_idx,
        pl.streams.len(),
    )
}

const BOUNDS_KEY: &str = "pip_window";
const DEFAULT_SIZE: Size<Pixels> = Size {
    width: px(480.),
    height: px(270.),
};
const MIN_SIZE: Size<Pixels> = Size {
    width: px(256.),
    height: px(144.),
};
const SIZE_PRESETS: &[(f32, f32)] = &[(384., 216.), (480., 270.), (640., 360.)];

fn save_bounds(window: &Window, cx: &App) {
    let b = window.bounds();
    if b.size.width < MIN_SIZE.width || b.size.height < MIN_SIZE.height {
        return;
    }
    let display = window
        .display(cx)
        .and_then(|d| d.uuid().ok())
        .map(|id| id.to_string());
    let v = serde_json::json!({
        "x": f32::from(b.origin.x), "y": f32::from(b.origin.y),
        "w": f32::from(b.size.width), "h": f32::from(b.size.height),
        "display": display,
    });
    store::kv_set(BOUNDS_KEY, &v.to_string());
}

/// The saved PiP size, if valid. Position is anchored cleanly to the bottom-right corner
/// of the display hosting the active main window (matching Stream Tube Desktop).
fn saved_size() -> Option<Size<Pixels>> {
    let v: serde_json::Value = serde_json::from_str(&store::kv_get(BOUNDS_KEY)?).ok()?;
    let f = |k: &str| v.get(k).and_then(|x| x.as_f64()).map(|x| px(x as f32));
    let sz = size(f("w")?, f("h")?);
    (sz.width >= MIN_SIZE.width && sz.height >= MIN_SIZE.height).then_some(sz)
}

#[derive(Default)]
struct MainDisplay(Option<DisplayId>);
impl Global for MainDisplay {}

pub(crate) fn set_main_display(window: &Window, cx: &mut App) {
    let b = window.bounds();
    if b.size.width < px(100.) || b.size.height < px(100.) {
        return;
    }
    if let Some(d) = window.display(cx) {
        cx.set_global(MainDisplay(Some(d.id())));
    }
}

pub(crate) fn main_display_id(cx: &App) -> Option<DisplayId> {
    cx.try_global::<MainDisplay>()
        .and_then(|m| m.0)
        .filter(|id| cx.displays().iter().any(|d| d.id() == *id))
        .or_else(|| cx.primary_display().map(|d| d.id()))
}

/// Bottom-right corner of the display hosting the active StreamTV window (falling back to primary),
/// keeping the saved size if valid — matching Stream Tube Desktop's PiP placement.
fn bottom_right_bounds(cx: &App) -> (Bounds<Pixels>, Option<DisplayId>) {
    let sz = saved_size().unwrap_or(DEFAULT_SIZE);
    let target_display = cx
        .try_global::<MainDisplay>()
        .and_then(|m| m.0)
        .and_then(|id| cx.displays().into_iter().find(|d| d.id() == id))
        .or_else(|| cx.primary_display());
    match target_display {
        Some(d) => {
            let b = d.visible_bounds();
            let w = sz.width.min((b.size.width - px(48.)).max(MIN_SIZE.width));
            let h = sz
                .height
                .min((b.size.height - px(48.)).max(MIN_SIZE.height));
            let clamped = Size {
                width: w,
                height: h,
            };
            let origin = point(
                b.origin.x + b.size.width - clamped.width - px(24.),
                b.origin.y + b.size.height - clamped.height - px(24.),
            );
            (Bounds::new(origin, clamped), Some(d.id()))
        }
        None => (Bounds::new(point(px(80.), px(80.)), sz), None),
    }
}

pub fn handle(cx: &App) -> Option<AnyWindowHandle> {
    cx.try_global::<PipWindow>()
        .and_then(|p| p.0.as_ref().map(|(handle, _)| *handle))
}

pub fn is_open(cx: &App) -> bool {
    handle(cx).is_some()
}

pub fn main_window(cx: &App) -> Option<AnyWindowHandle> {
    let pip = handle(cx);
    let preview = super::preview::handle(cx);
    cx.windows()
        .into_iter()
        .find(|w| Some(*w) != pip && Some(*w) != preview)
}

fn owner(cx: &App) -> Option<Entity<Player>> {
    cx.try_global::<PipWindow>()
        .and_then(|p| p.0.as_ref().map(|(_, player)| player.clone()))
}

/// Toggles Picture-in-Picture on or off.
pub fn toggle(cx: &mut App) {
    if let Some(h) = handle(cx) {
        let _ = h.update(cx, |_, window, cx| return_to_main(window, cx));
    } else {
        open(cx);
    }
}

/// Applies the current `Settings::pip_always_on_top` flag to an already-open PiP window.
pub fn apply_always_on_top(cx: &mut App) {
    let on_top = store::settings_snapshot().pip_always_on_top;
    if let Some(h) = handle(cx) {
        let _ = h.update(cx, |_, window, _| {
            let _ = set_window_always_on_top(window, on_top);
        });
    }
}

pub fn open(cx: &mut App) {
    open_pip(cx, true);
}

/// Called when the main window is minimized (`true`) or restored (`false`).
/// Mirrors Stream Tube Desktop's automatic PiP: minimizing while a stream is actively playing
/// opens PiP without stealing focus; restoring the main window closes an auto-opened PiP.
pub(crate) fn main_window_minimized(minimized: bool, cx: &mut App) {
    if !minimized {
        if auto_opened(cx)
            && let Some(h) = handle(cx)
        {
            let _ = h.update(cx, |_, window, cx| close(window, cx));
        }
        return;
    }
    let s = store::settings_snapshot();
    if !s.auto_pip || handle(cx).is_some() {
        return;
    }
    let active = player(cx);
    let playing = {
        let p = active.read(cx);
        p.current.is_some() && !p.paused && !p.eof && p.error.is_none()
    };
    if !playing {
        return;
    }
    open_pip(cx, false);
    if handle(cx).is_some() {
        cx.set_global(AutoOpened(true));
    }
}

fn open_pip(cx: &mut App, take_focus: bool) {
    cx.set_global(AutoOpened(false));
    let active = player(cx);
    if let Some(h) = handle(cx)
        && (!take_focus || h.update(cx, |_, window, _| window.activate_window()).is_ok())
    {
        return;
    }
    let on_top = store::settings_snapshot().pip_always_on_top;
    let (bounds, display_id) = bottom_right_bounds(cx);
    let opts = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        display_id,
        window_decorations: Some(WindowDecorations::Client),
        titlebar: None,
        kind: WindowKind::PopUp,
        is_resizable: true,
        is_minimizable: false,
        focus: take_focus,
        window_min_size: Some(MIN_SIZE),
        inactive_frame_interval: None,
        low_power_frame_interval: None,
        ..Default::default()
    };
    let res = gpui_kit::open_window(opts, cx, |window, cx| {
        let _ = set_window_always_on_top(window, on_top);
        let pl = active.clone();
        let view = cx.new(|cx| {
            let mut v = PlayerView::new(pl.clone(), cx);
            v.pip = true;
            v
        });
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        cx.new(|cx| {
            let init_sig = hud_sig(pl.read(cx));
            // Only re-render PipView chrome when playback metadata changes (not on every 60fps frame!)
            let _player_sub = cx.observe(&pl, |this: &mut PipView, pl, cx| {
                let sig = hud_sig(pl.read(cx));
                if sig != this.last_hud_sig {
                    this.last_hud_sig = sig;
                    cx.notify();
                }
            });
            let _bounds = cx.observe_window_bounds(window, |this: &mut PipView, window, cx| {
                this.save_bounds = Some(cx.spawn_in(window, async move |_, cx| {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(300))
                        .await;
                    let _ = cx.update(|window, cx| save_bounds(window, cx));
                }));
            });
            PipView {
                view,
                player: pl,
                focus,
                last_hud_sig: init_sig,
                #[cfg(windows)]
                resize_drag: None,
                _player_sub,
                _bounds,
                save_bounds: None,
            }
        })
    });
    match res {
        Ok((h, _)) => {
            cx.set_global(PipWindow(Some((h, active.clone()))));
            let _ = h.update(cx, |_, window, cx| {
                let _ = set_window_always_on_top(window, on_top);
                crate::idle_inhibit::set_pip_window(cx, Some(window));
            });
            active.update(cx, |p, cx| p.set_in_pip(true, cx));
        }
        Err(e) => toast(cx, e.to_string()),
    }
    cx.refresh_windows();
}

pub fn close(window: &mut Window, cx: &mut App) {
    save_bounds(window, cx);
    clear(cx);
    window.remove_window();
    cx.refresh_windows();
}

/// Closes PiP and restores/activates the main StreamTV window.
pub fn return_to_main(window: &mut Window, cx: &mut App) {
    close(window, cx);
    if let Some(main) = main_window(cx) {
        let _ = main.update(cx, |_, w, _| {
            crate::ui::app::restore_window(w);
            w.activate_window();
        });
    }
}

fn clear(cx: &mut App) {
    let previous = owner(cx);
    cx.set_global(PipWindow(None));
    cx.set_global(AutoOpened(false));
    if let Some(previous) = previous {
        previous.update(cx, |p, cx| p.set_in_pip(false, cx));
    }
    crate::idle_inhibit::set_pip_window(cx, None);
    player(cx).update(cx, |p, cx| p.refresh_idle_guard(cx));
}

fn cycle_pip_size(window: &mut Window, cx: &mut App) {
    let cur_w = f32::from(window.bounds().size.width);
    let next = SIZE_PRESETS
        .iter()
        .copied()
        .find(|&(w, _)| w > cur_w + 24.0)
        .unwrap_or(SIZE_PRESETS[0]);
    window.resize(size(px(next.0), px(next.1)));
    save_bounds(window, cx);
}

/// Toggles the OS "always on top" flag for `window` (native Win32 `HWND_TOPMOST` on Windows).
pub(crate) fn set_window_always_on_top(window: &Window, on_top: bool) -> bool {
    #[cfg(windows)]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        #[link(name = "user32")]
        unsafe extern "system" {
            fn SetWindowPos(
                hwnd: isize,
                hwnd_insert_after: isize,
                x: i32,
                y: i32,
                cx: i32,
                cy: i32,
                flags: u32,
            ) -> i32;
        }
        const HWND_TOPMOST: isize = -1;
        const HWND_NOTOPMOST: isize = -2;
        const SWP_NOSIZE: u32 = 0x0001;
        const SWP_NOMOVE: u32 = 0x0002;
        const SWP_NOACTIVATE: u32 = 0x0010;
        if let Ok(h) = HasWindowHandle::window_handle(window)
            && let RawWindowHandle::Win32(w) = h.as_raw()
        {
            let insert_after = if on_top { HWND_TOPMOST } else { HWND_NOTOPMOST };
            // SAFETY: Valid HWND belonging to the live GPUI window on this thread.
            let ok = unsafe {
                SetWindowPos(
                    w.hwnd.get(),
                    insert_after,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                )
            };
            return ok != 0;
        }
        false
    }
    #[cfg(not(windows))]
    {
        let _ = (window, on_top);
        false
    }
}

pub(crate) fn begin_window_move(window: &Window) {
    #[cfg(windows)]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        #[repr(C)]
        struct Pt {
            x: i32,
            y: i32,
        }
        #[link(name = "user32")]
        unsafe extern "system" {
            fn ReleaseCapture() -> i32;
            fn GetCursorPos(p: *mut Pt) -> i32;
            fn PostMessageW(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> i32;
        }
        const WM_NCLBUTTONDOWN: u32 = 0x00A1;
        const HTCAPTION: usize = 2;
        if let Ok(h) = HasWindowHandle::window_handle(window)
            && let RawWindowHandle::Win32(w) = h.as_raw()
        {
            // SAFETY: Plain Win32 calls on a live window owned by this process.
            unsafe {
                let mut p = Pt { x: 0, y: 0 };
                GetCursorPos(&mut p);
                let lparam = ((p.y as u16 as isize) << 16) | (p.x as u16 as isize);
                ReleaseCapture();
                PostMessageW(w.hwnd.get(), WM_NCLBUTTONDOWN, HTCAPTION, lparam);
            }
        }
    }
    #[cfg(not(windows))]
    window.start_window_move();
}

#[cfg(windows)]
fn start_win32_resize(window: &Window, edge: ResizeEdge) -> Option<PipResizeDrag> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    #[repr(C)]
    struct Pt {
        x: i32,
        y: i32,
    }
    #[repr(C)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetCursorPos(p: *mut Pt) -> i32;
        fn GetWindowRect(hwnd: isize, r: *mut Rect) -> i32;
    }
    let RawWindowHandle::Win32(w) = HasWindowHandle::window_handle(window).ok()?.as_raw() else {
        return None;
    };
    let mut pt = Pt { x: 0, y: 0 };
    let mut rc = Rect {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: Plain Win32 queries on a live HWND owned by this process.
    let ok = unsafe {
        GetCursorPos(&mut pt) != 0 && GetWindowRect(w.hwnd.get(), &mut rc) != 0
    };
    if !ok {
        return None;
    }
    let scale = window.scale_factor();
    Some(PipResizeDrag {
        edge,
        start_x: pt.x,
        start_y: pt.y,
        start_left: rc.left,
        start_top: rc.top,
        start_right: rc.right,
        start_bottom: rc.bottom,
        min_w: (f32::from(MIN_SIZE.width) * scale).round() as i32,
        min_h: (f32::from(MIN_SIZE.height) * scale).round() as i32,
    })
}

#[cfg(windows)]
fn apply_win32_resize(window: &Window, drag: PipResizeDrag) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    #[repr(C)]
    struct Pt {
        x: i32,
        y: i32,
    }
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetCursorPos(p: *mut Pt) -> i32;
        fn SetWindowPos(
            hwnd: isize,
            hwnd_insert_after: isize,
            x: i32,
            y: i32,
            cx: i32,
            cy: i32,
            flags: u32,
        ) -> i32;
    }
    const SWP_NOZORDER: u32 = 0x0004;
    const SWP_NOACTIVATE: u32 = 0x0010;
    let Ok(h) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::Win32(w) = h.as_raw() else {
        return;
    };
    let mut pt = Pt { x: 0, y: 0 };
    // SAFETY: Plain Win32 calls on a live HWND owned by this process.
    unsafe {
        if GetCursorPos(&mut pt) == 0 {
            return;
        }
        let dx = pt.x - drag.start_x;
        let dy = pt.y - drag.start_y;
        let mut left = drag.start_left;
        let mut top = drag.start_top;
        let mut right = drag.start_right;
        let mut bottom = drag.start_bottom;
        match drag.edge {
            ResizeEdge::Left => left = (drag.start_left + dx).min(drag.start_right - drag.min_w),
            ResizeEdge::Right => right = (drag.start_right + dx).max(drag.start_left + drag.min_w),
            ResizeEdge::Top => top = (drag.start_top + dy).min(drag.start_bottom - drag.min_h),
            ResizeEdge::Bottom => {
                bottom = (drag.start_bottom + dy).max(drag.start_top + drag.min_h)
            }
            ResizeEdge::TopLeft => {
                left = (drag.start_left + dx).min(drag.start_right - drag.min_w);
                top = (drag.start_top + dy).min(drag.start_bottom - drag.min_h);
            }
            ResizeEdge::TopRight => {
                right = (drag.start_right + dx).max(drag.start_left + drag.min_w);
                top = (drag.start_top + dy).min(drag.start_bottom - drag.min_h);
            }
            ResizeEdge::BottomLeft => {
                left = (drag.start_left + dx).min(drag.start_right - drag.min_w);
                bottom = (drag.start_bottom + dy).max(drag.start_top + drag.min_h);
            }
            ResizeEdge::BottomRight => {
                right = (drag.start_right + dx).max(drag.start_left + drag.min_w);
                bottom = (drag.start_bottom + dy).max(drag.start_top + drag.min_h);
            }
        }
        SetWindowPos(
            w.hwnd.get(),
            0,
            left,
            top,
            right - left,
            bottom - top,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

#[cfg(not(windows))]
fn begin_window_resize(window: &Window, edge: ResizeEdge) {
    window.start_window_resize(edge);
}

pub fn window_closed(id: WindowId, cx: &mut App) {
    if handle(cx).is_some_and(|h| h.window_id() == id) {
        clear(cx);
        cx.refresh_windows();
    }
}

pub(super) fn main_surface(
    view: &Entity<PlayerView>,
    window: &Window,
    cx: &App,
) -> super::slot::SlotFollower {
    let content = if handle(cx).is_some() {
        placeholder().into_any_element()
    } else {
        view.clone().into_any_element()
    };
    super::slot::SlotFollower::for_window(window, cx, content)
}

fn placeholder() -> impl IntoElement {
    div()
        .size_full()
        .bg(black())
        .text_color(white())
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_3()
        .child(icon("picture-in-picture").size_8().text_color(white()))
        .child(t("Playing in picture-in-picture").to_string())
        .child(
            div()
                .id("return-from-pip")
                .px_4()
                .py_2()
                .rounded_full()
                .bg(hsla(0., 0., 1., 0.15))
                .hover(|s| s.bg(hsla(0., 0., 1., 0.25)))
                .cursor_pointer()
                .text_sm()
                .child(t("Return to player").to_string())
                .on_click(|_, _, cx| {
                    if let Some(h) = handle(cx) {
                        let _ = h.update(cx, |_, window, cx| return_to_main(window, cx));
                    }
                }),
        )
}

impl PipView {
    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        use crate::shortcuts::{self, Action};
        if ev.keystroke.key.eq_ignore_ascii_case("escape") {
            return_to_main(window, cx);
            cx.stop_propagation();
            return;
        }
        let settings = store::settings_snapshot();
        const PIP_ACTIONS: &[Action] = &[
            Action::PlayPause,
            Action::VolumeUp,
            Action::VolumeDown,
            Action::Mute,
            Action::ChannelUp,
            Action::ChannelDown,
            Action::PreviousChannel,
            Action::NextStreamSource,
            Action::ReloadStream,
            Action::Record,
            Action::Screenshot,
            Action::RotateVideo,
            Action::Pip,
        ];
        let matched = shortcuts::match_in(&settings.shortcuts, PIP_ACTIONS, ev);
        match matched {
            Some(Action::Pip) => {
                return_to_main(window, cx);
                cx.stop_propagation();
                return;
            }
            Some(Action::ChannelUp) => {
                crate::ui::app::step_channel(1, cx);
                cx.stop_propagation();
                return;
            }
            Some(Action::ChannelDown) => {
                crate::ui::app::step_channel(-1, cx);
                cx.stop_propagation();
                return;
            }
            Some(Action::PreviousChannel) => {
                crate::ui::app::switch_previous_channel(cx);
                cx.stop_propagation();
                return;
            }
            _ => {}
        }

        let space = !ev.keystroke.modifiers.control
            && !ev.keystroke.modifiers.alt
            && !ev.keystroke.modifiers.platform
            && ev.keystroke.key.eq_ignore_ascii_case("space");
        let handled = self.player.update(cx, |pl, cx| {
            if pl.current.is_none() {
                return false;
            }
            match matched {
                Some(Action::PlayPause) if !ev.is_held => pl.toggle_pause_with_feedback(cx),
                Some(Action::VolumeUp) => {
                    pl.set_volume(pl.volume + 5.0);
                    pl.show_keyboard_feedback(KeyboardFeedback::Volume(pl.volume), cx);
                }
                Some(Action::VolumeDown) => {
                    pl.set_volume(pl.volume - 5.0);
                    pl.show_keyboard_feedback(KeyboardFeedback::Volume(pl.volume), cx);
                }
                Some(Action::Mute) => pl.toggle_mute_with_feedback(cx),
                Some(Action::NextStreamSource) => pl.next_stream(cx),
                Some(Action::ReloadStream) => pl.reload(cx),
                Some(Action::Record) => pl.toggle_recording(cx),
                Some(Action::Screenshot) => pl.screenshot(cx),
                Some(Action::RotateVideo) => pl.cycle_rotation(),
                None if space && !ev.is_held => pl.toggle_pause_with_feedback(cx),
                _ => return false,
            }
            cx.notify();
            true
        });
        if handled {
            cx.stop_propagation();
        }
    }
}

impl Render for PipView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = pal(cx);
        let on_top = store::settings_snapshot().pip_always_on_top;
        let (title, ch_num, paused, muted, volume, is_live, stream_count, stream_idx) = {
            let pl = self.player.read(cx);
            (
                pl.current
                    .as_ref()
                    .map(|c| c.title.clone())
                    .unwrap_or_else(|| "StreamTV".into()),
                pl.active_channel
                    .as_ref()
                    .map(|c| c.number)
                    .filter(|&n| n > 0),
                pl.paused,
                pl.muted,
                pl.volume,
                pl.is_live(),
                pl.streams.len(),
                pl.active_stream_idx,
            )
        };
        let pl_play = self.player.clone();
        let pl_reload = self.player.clone();
        let pl_mute = self.player.clone();
        let pl_src = self.player.clone();

        let root = div()
            .id("pip")
            .group("pip")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| window.focus(&this.focus, cx)),
            );

        #[cfg(windows)]
        let root = root
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, window, cx| {
                if let Some(drag) = this.resize_drag {
                    if ev.pressed_button == Some(MouseButton::Left) {
                        apply_win32_resize(window, drag);
                    } else {
                        this.resize_drag = None;
                        save_bounds(window, cx);
                    }
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    if this.resize_drag.take().is_some() {
                        save_bounds(window, cx);
                    }
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    if this.resize_drag.take().is_some() {
                        save_bounds(window, cx);
                    }
                }),
            );

        root
            .relative()
            .size_full()
            .font_family(UI_FONT)
            .bg(black())
            .border_1()
            .border_color(p.border_strong)
            .child(self.view.clone())
            // Top hover bar: channel title + size cycle + pin + expand + close
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(px(34.))
                    .px_1p5()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_1()
                    .invisible()
                    .group_hover("pip", |s| s.visible())
                    .bg(linear_gradient(
                        180.,
                        linear_color_stop(hsla(0., 0., 0., 0.78), 0.),
                        linear_color_stop(hsla(0., 0., 0., 0.), 1.),
                    ))
                    .child(
                        div()
                            .id("pip-drag")
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .px_1p5()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .window_control_area(WindowControlArea::Drag)
                            .when(is_live, |d| {
                                d.child(
                                    div()
                                        .size(px(6.))
                                        .flex_none()
                                        .rounded_full()
                                        .bg(p.status_live),
                                )
                            })
                            .when_some(ch_num, |d, num| {
                                d.child(
                                    div()
                                        .font_family(MONO_FONT)
                                        .text_size(px(10.5))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(p.accent)
                                        .child(format!("#{num}")),
                                )
                            })
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(white())
                                    .truncate()
                                    .child(title),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_0p5()
                            .flex_none()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .child(pip_icon_btn("pip-size", "square", false, p.accent, |_, window, cx| {
                                cycle_pip_size(window, cx);
                            }))
                            .child(pip_icon_btn("pip-pin", "pin", on_top, p.accent, |_, window, cx| {
                                let next = !store::settings_snapshot().pip_always_on_top;
                                store::update_settings(|s| s.pip_always_on_top = next);
                                let _ = set_window_always_on_top(window, next);
                                cx.refresh_windows();
                            }))
                            .child(crate::player::view::expand_button(self.player.clone()))
                            .child(
                                div()
                                    .id("pip-close")
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .size(px(28.))
                                    .rounded(px(6.))
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(p.status_rec))
                                    .child(icon("x").size(px(14.)).text_color(white()))
                                    .on_click(|_, window, cx| {
                                        cx.stop_propagation();
                                        close(window, cx);
                                    }),
                            ),
                    ),
            )
            // Bottom hover mini-controls: prev/play/next/reload/mute/mirror
            .child(
                div()
                    .absolute()
                    .bottom_0()
                    .left_0()
                    .right_0()
                    .h(px(38.))
                    .px_2()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .invisible()
                    .group_hover("pip", |s| s.visible())
                    .bg(linear_gradient(
                        180.,
                        linear_color_stop(hsla(0., 0., 0., 0.), 0.),
                        linear_color_stop(hsla(0., 0., 0., 0.82), 1.),
                    ))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_0p5()
                            .child(pip_icon_btn("pip-prev", "chevron-left", false, p.accent, |_, _, cx| {
                                crate::ui::app::step_channel(-1, cx);
                            }))
                            .child(pip_icon_btn(
                                "pip-play",
                                if paused { "play-fill" } else { "pause-fill" },
                                false,
                                p.accent,
                                move |_, _, cx| {
                                    pl_play.update(cx, |pl, cx| pl.toggle_pause(cx));
                                },
                            ))
                            .child(pip_icon_btn("pip-next", "chevron-right", false, p.accent, |_, _, cx| {
                                crate::ui::app::step_channel(1, cx);
                            }))
                            .child(pip_icon_btn("pip-reload", "refresh-cw", false, p.accent, move |_, _, cx| {
                                pl_reload.update(cx, |pl, cx| pl.reload(cx));
                            })),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .when(stream_count > 1, |d| {
                                d.child(
                                    div()
                                        .id("pip-next-src")
                                        .px_1p5()
                                        .py_0p5()
                                        .rounded_sm()
                                        .bg(hsla(0., 0., 1., 0.16))
                                        .hover(|s| s.bg(hsla(0., 0., 1., 0.28)))
                                        .cursor_pointer()
                                        .text_xs()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(white())
                                        .child(tf!("Source {0}/{1}", stream_idx + 1, stream_count))
                                        .on_click(move |_, _, cx| {
                                            cx.stop_propagation();
                                            pl_src.update(cx, |pl, cx| pl.next_stream(cx));
                                        }),
                                )
                            })
                            .child(pip_icon_btn(
                                "pip-mute",
                                if muted || volume <= 0.0 {
                                    "volume-x"
                                } else {
                                    "volume-2"
                                },
                                false,
                                p.accent,
                                move |_, _, cx| {
                                    pl_mute.update(cx, |pl, cx| pl.toggle_mute_with_feedback(cx));
                                },
                            ))
                            .child(
                                div()
                                    .font_family(MONO_FONT)
                                    .text_size(px(10.5))
                                    .text_color(p.text2)
                                    .w(px(34.))
                                    .child(format!("{volume:.0}%")),
                            ),
                    ),
            )
            .child(pip_resize_handle("pip-rz-t", ResizeEdge::Top, cx))
            .child(pip_resize_handle("pip-rz-b", ResizeEdge::Bottom, cx))
            .child(pip_resize_handle("pip-rz-l", ResizeEdge::Left, cx))
            .child(pip_resize_handle("pip-rz-r", ResizeEdge::Right, cx))
            .child(pip_resize_handle("pip-rz-tl", ResizeEdge::TopLeft, cx))
            .child(pip_resize_handle("pip-rz-tr", ResizeEdge::TopRight, cx))
            .child(pip_resize_handle("pip-rz-bl", ResizeEdge::BottomLeft, cx))
            .child(pip_resize_handle("pip-rz-br", ResizeEdge::BottomRight, cx))
    }
}

fn pip_icon_btn(
    id: &'static str,
    ico: &'static str,
    active: bool,
    accent: Hsla,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(28.))
        .rounded_md()
        .cursor_pointer()
        .when(active, |d| d.bg(hsla(0., 0., 1., 0.16)))
        .hover(|s| s.bg(hsla(0., 0., 1., 0.18)))
        .child(
            icon(ico)
                .size_3p5()
                .text_color(if active { accent } else { rgb(0xffffff).into() }),
        )
        .on_click(move |ev, window, cx| {
            cx.stop_propagation();
            on_click(ev, window, cx);
        })
}

fn pip_resize_handle(id: &'static str, edge: ResizeEdge, cx: &mut Context<PipView>) -> Stateful<Div> {
    let edge_px = px(8.);
    let corner_px = px(14.);
    let d = div().id(id).absolute();
    let d = match edge {
        ResizeEdge::Top => d
            .top_0()
            .left(corner_px)
            .right(corner_px)
            .h(edge_px)
            .cursor_ns_resize(),
        ResizeEdge::Bottom => d
            .bottom_0()
            .left(corner_px)
            .right(corner_px)
            .h(edge_px)
            .cursor_ns_resize(),
        ResizeEdge::Left => d
            .left_0()
            .top(corner_px)
            .bottom(corner_px)
            .w(edge_px)
            .cursor_ew_resize(),
        ResizeEdge::Right => d
            .right_0()
            .top(corner_px)
            .bottom(corner_px)
            .w(edge_px)
            .cursor_ew_resize(),
        ResizeEdge::TopLeft => d.top_0().left_0().size(corner_px).cursor_nwse_resize(),
        ResizeEdge::TopRight => d.top_0().right_0().size(corner_px).cursor_nesw_resize(),
        ResizeEdge::BottomLeft => d.bottom_0().left_0().size(corner_px).cursor_nesw_resize(),
        ResizeEdge::BottomRight => d.bottom_0().right_0().size(corner_px).cursor_nwse_resize(),
    };
    #[cfg(windows)]
    {
        d.on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.resize_drag = start_win32_resize(window, edge);
            }),
        )
    }
    #[cfg(not(windows))]
    {
        let _ = cx;
        d.on_mouse_down(MouseButton::Left, move |_, window, cx| {
            cx.stop_propagation();
            begin_window_resize(window, edge);
        })
    }
}
