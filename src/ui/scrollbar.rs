//! Minimal native vertical scrollbar for GPUI `ScrollHandle`, replacing `gpui_kit::component::scroll`.
use super::*;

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
    let track_pad = 4.0;
    let track_h = (viewport_h - track_pad * 2.0).max(16.0);
    let thumb_h = ((viewport_h / total_h) * track_h).clamp(24.0, track_h);
    let progress = (-scroll_y / max_scroll).clamp(0.0, 1.0);
    let thumb_y = track_pad + progress * (track_h - thumb_h);
    Some((thumb_y, thumb_h))
}

impl RenderOnce for Scrollbar {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let p = pal(cx);
        let handle = self.handle;
        let thumb_color = match self.mode {
            ScrollbarMode::Always => p.text3.opacity(0.55),
            ScrollbarMode::Hover => p.text3.opacity(0.32),
        };
        div()
            .id(self.id)
            .absolute()
            .top_0()
            .bottom_0()
            .right_0()
            .w(px(10.))
            .child(
                canvas(
                    move |_, _, _| {},
                    move |bounds, _, window, _| {
                        let max_off = f32::from(handle.max_offset().y);
                        let viewport_h = f32::from(bounds.size.height);
                        let scroll_y = f32::from(handle.offset().y);
                        let Some((thumb_y, thumb_h)) =
                            compute_thumb_metrics(viewport_h, max_off, scroll_y)
                        else {
                            return;
                        };
                        let thumb_w = px(5.);
                        let x = bounds.origin.x + bounds.size.width - thumb_w - px(2.5);
                        let rect = Bounds::new(
                            point(x, bounds.origin.y + px(thumb_y)),
                            size(thumb_w, px(thumb_h)),
                        );
                        window.paint_quad(fill(rect, thumb_color).corner_radii(px(3.)));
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
        assert!((y_top - 4.0).abs() < 0.01);
        let (y_bot, h2) = compute_thumb_metrics(400.0, 1200.0, -1200.0).unwrap();
        assert!((h - h2).abs() < 0.01);
        assert!(y_bot > y_top);
    }
}
