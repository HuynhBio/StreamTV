//! Shared page scrolling and layout helpers.
use super::*;
use gpui_kit::component::scroll::{Scrollbar, ScrollbarMode};

pub fn page_scroll(id: &'static str, handle: &ScrollHandle) -> PageScroll {
    PageScroll {
        id,
        inner: div()
            .id("page-scroll-content")
            .absolute()
            .inset_0()
            .overflow_y_scroll()
            .track_scroll(handle),
        handle: handle.clone(),
    }
}

#[derive(IntoElement)]
pub struct PageScroll {
    id: &'static str,
    inner: Stateful<Div>,
    handle: ScrollHandle,
}

impl PageScroll {
    pub fn flex_col(mut self) -> Self {
        self.inner = self.inner.flex().flex_col();
        self
    }

    pub fn pad_bottom(mut self, pad: Pixels) -> Self {
        self.inner = self.inner.pb(pad);
        self
    }
}

impl ParentElement for PageScroll {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.inner.extend(elements);
    }
}

impl RenderOnce for PageScroll {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let settings = crate::store::settings_snapshot();
        let mode = if settings.always_scrollbars {
            ScrollbarMode::Always
        } else {
            ScrollbarMode::Hover
        };
        div()
            .id(self.id)
            .relative()
            .size_full()
            .overflow_hidden()
            .child(self.inner)
            .when(!window.is_inspector_picking(cx), |page| {
                page.child(
                    div().absolute().inset_0().child(
                        Scrollbar::vertical(&self.handle)
                            .id("page-scrollbar")
                            .mode(mode)
                            .viewport_from_layout(),
                    ),
                )
            })
    }
}

pub fn section_title(text: impl Into<SharedString>, cx: &App) -> Div {
    let p = pal(cx);
    div()
        .text_size(px(16.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(p.text)
        .child(text.into())
}

