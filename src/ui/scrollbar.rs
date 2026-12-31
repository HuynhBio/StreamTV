//! Minimal native vertical scrollbar for GPUI `ScrollHandle`, replacing `gpui_kit::component::scroll`.
//! Supports both track clicking and smooth mouse thumb dragging.
use super::*;
use std::cell::Cell;
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollbarMode {
    Always,
    Hover,
}

#[derive(IntoElement)]
pub struct Scrollbar {
    id: ElementId,
    handle: ScrollHandle,
    mode: ScrollbarMode,
}

impl Scrollbar {
    pub fn vertical(handle: &ScrollHandle) -> Self {
        Self {
            id: ElementId::Name("scrollbar".into()),
            handle: handle.clone(),
            mode: ScrollbarMode::Hover,
        }
    }

    pub fn id(mut self, id: impl Into<ElementId>) -> Self {
        self.id = id.into();
        self
    }

    pub fn mode(mut self, mode: ScrollbarMode) -> Self {
        self.mode = mode;
        self
    }

    pub fn viewport_from_layout(self) -> Self {
        self
    }
}

const TRACK_PAD: f32 = 4.0;
const MIN_THUMB_H: f32 = 24.0;

/// Computes `(thumb_top, thumb_height)` in logical pixels for a vertical scrollbar track.
/// Returns `None` when the content fits inside the viewport (`max_scroll <= 0`).
pub(crate) fn compute_thumb_metrics(
    viewport_h: f32,
    max_scroll: f32,
    scroll_y: f32,
) -> Option<(f32, f32)> {
    if !viewport_h.is_finite() || !max_scroll.is_finite() || viewport_h <= 8.0 || max_scroll <= 1.0
    {
        return None;
    }
    let total_h = viewport_h + max_scroll;
    let track_h = (viewport_h - TRACK_PAD * 2.0).max(16.0);
    let thumb_h = ((viewport_h / total_h) * track_h).clamp(MIN_THUMB_H, track_h);
    let progress = (-scroll_y / max_scroll).clamp(0.0, 1.0);
    let thumb_y = TRACK_PAD + progress * (track_h - thumb_h);
    Some((thumb_y, thumb_h))
}

/// Maps a vertical drag delta (or track-click position) onto a clamped GPUI `scroll_y` (`-max_scroll..=0`).
pub(crate) fn scroll_y_for_thumb_drag(
    start_scroll_y: f32,
    delta_y: f32,
    viewport_h: f32,
    max_scroll: f32,
) -> f32 {
    let Some((_, thumb_h)) = compute_thumb_metrics(viewport_h, max_scroll, start_scroll_y) else {
        return 0.0;
    };
    let track_h = (viewport_h - TRACK_PAD * 2.0).max(16.0);
    let travel = (track_h - thumb_h).max(1.0);
    let next = start_scroll_y - (delta_y / travel) * max_scroll;
    next.clamp(-max_scroll, 0.0)
}

#[derive(Clone, Copy)]
struct DragState {
    start_mouse_y: f32,
    start_scroll_y: f32,
}

impl RenderOnce for Scrollbar {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let p = pal(cx);
        let handle = self.handle;
        let drag: Rc<Cell<Option<DragState>>> = window
            .use_state(cx, |_, _| Rc::new(Cell::new(None)))
            .read(cx)
            .clone();
        let thumb_color = match self.mode {
            ScrollbarMode::Always => p.text3.opacity(0.55),
            ScrollbarMode::Hover => p.text3.opacity(0.35),
        };
        let thumb_active = p.text2.opacity(0.75);

        div()
            .id(self.id)
            .absolute()
            .top_0()
            .bottom_0()
            .right_0()
            .w(px(12.))
            .child(
                canvas(
                    |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
                    move |bounds, hitbox, window, _| {
                        let max_off = f32::from(handle.max_offset().y);
                        let viewport_h = f32::from(bounds.size.height);
                        let scroll_y = f32::from(handle.offset().y);
                        let Some((thumb_y, thumb_h)) =
                            compute_thumb_metrics(viewport_h, max_off, scroll_y)
                        else {
                            drag.set(None);
                            return;
                        };

                        let dragging = drag.get().is_some();
                        let hovered = hitbox.is_hovered(window);
                        let color = if dragging || hovered {
                            thumb_active
                        } else {
                            thumb_color
                        };
                        let thumb_w = if dragging || hovered { px(6.) } else { px(5.) };
                        let x = bounds.origin.x + bounds.size.width - thumb_w - px(2.5);
                        let rect = Bounds::new(
                            point(x, bounds.origin.y + px(thumb_y)),
                            size(thumb_w, px(thumb_h)),
                        );
                        window.paint_quad(fill(rect, color).corner_radii(px(3.)));

                        // Wire mouse down / move / up for thumb dragging & track jump.
                        let drag_down = drag.clone();
                        let handle_down = handle.clone();
                        window.on_mouse_event(move |ev: &MouseDownEvent, phase, window, cx| {
                            if !phase.bubble()
                                || ev.button != MouseButton::Left
                                || !hitbox.is_hovered(window)
                            {
                                return;
                            }
                            let cur_max = f32::from(handle_down.max_offset().y);
                            let cur_y = f32::from(handle_down.offset().y);
                            let Some((ty, th)) =
                                compute_thumb_metrics(viewport_h, cur_max, cur_y)
                            else {
                                return;
                            };
                            let rel_y = f32::from(ev.position.y - bounds.origin.y);
                            let start_scroll = if rel_y >= ty && rel_y <= ty + th {
                                cur_y
                            } else {
                                // Click on track: jump thumb center to pointer immediately.
                                let track_h = (viewport_h - TRACK_PAD * 2.0).max(16.0);
                                let travel = (track_h - th).max(1.0);
                                let frac = ((rel_y - TRACK_PAD - th * 0.5) / travel).clamp(0.0, 1.0);
                                let jumped = -(frac * cur_max);
                                let off = handle_down.offset();
                                handle_down.set_offset(point(off.x, px(jumped)));
                                jumped
                            };
                            drag_down.set(Some(DragState {
                                start_mouse_y: f32::from(ev.position.y),
                                start_scroll_y: start_scroll,
                            }));
                            cx.stop_propagation();
                            window.refresh();
                        });

                        let drag_move = drag.clone();
                        let handle_move = handle.clone();
                        window.on_mouse_event(move |ev: &MouseMoveEvent, phase, window, cx| {
                            if !phase.capture() {
                                return;
                            }
                            let Some(st) = drag_move.get() else {
                                return;
                            };
                            if ev.pressed_button != Some(MouseButton::Left) {
                                drag_move.set(None);
                                return;
                            }
                            let cur_max = f32::from(handle_move.max_offset().y);
                            let delta = f32::from(ev.position.y) - st.start_mouse_y;
                            let next_y = scroll_y_for_thumb_drag(
                                st.start_scroll_y,
                                delta,
                                viewport_h,
                                cur_max,
                            );
                            let off = handle_move.offset();
                            handle_move.set_offset(point(off.x, px(next_y)));
                            cx.stop_propagation();
                            window.refresh();
                        });

                        let drag_up = drag.clone();
                        window.on_mouse_event(move |ev: &MouseUpEvent, phase, window, _| {
                            if phase.capture()
                                && ev.button == MouseButton::Left
                                && drag_up.replace(None).is_some()
                            {
                                window.refresh();
                            }
                        });
                    },
                )
                .size_full(),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn scrollbar_thumb_metrics_hide_when_no_overflow_and_clamp_progress() {
        assert!(compute_thumb_metrics(400.0, 0.0, 0.0).is_none());
        let (y_top, h) = compute_thumb_metrics(400.0, 1200.0, 0.0).unwrap();
        assert!(h >= 24.0 && h < 400.0);
        assert!((y_top - TRACK_PAD).abs() < 0.01);
        let (y_bot, h2) = compute_thumb_metrics(400.0, 1200.0, -1200.0).unwrap();
        assert!((h - h2).abs() < 0.01);
        assert!(y_bot > y_top);
    }

    #[::core::prelude::v1::test]
    fn scrollbar_drag_maps_pointer_delta_to_scroll_offset() {
        let scrolled = scroll_y_for_thumb_drag(0.0, 100.0, 400.0, 1200.0);
        assert!(scrolled < 0.0 && scrolled >= -1200.0);
        // Huge positive drag clamps cleanly at -max_scroll
        let bottom = scroll_y_for_thumb_drag(0.0, 10_000.0, 400.0, 1200.0);
        assert!((bottom - (-1200.0)).abs() < 0.01);
        // Huge negative drag clamps cleanly at 0
        let top = scroll_y_for_thumb_drag(-600.0, -10_000.0, 400.0, 1200.0);
        assert!(top.abs() < 0.01);
    }
}
