pub mod app;
pub mod app_icon;
pub mod image_cache;
#[allow(dead_code)]
pub mod motion;
pub mod pages;
pub mod pip;
pub mod preview;
pub mod slot;
#[cfg(any(target_os = "linux", target_os = "windows"))]
mod topbar_drag;
pub mod widgets;

use gpui_kit::*;
pub use gpui_kit::prelude::*;
use std::sync::Arc;

pub const UI_FONT: &str = "Inter";
pub const MONO_FONT: &str = "JetBrains Mono";

// ───────────────────────── palette ─────────────────────────

#[derive(Clone, Copy)]
#[allow(dead_code)]
pub struct Pal {
    pub dark: bool,
    /// `bg_base` (`#090B0E`): Deepest background (inputs, scrollbar tracks, progress tracks)
    pub bg: Hsla,
    /// `bg_surface` (`#11141A`): Primary chrome (Titlebar, Left Sidebar, Right EPG Drawer)
    pub surface: Hsla,
    /// `bg_elevated` (`#171B24`): Active cards, elevated buttons, modal containers
    pub surface2: Hsla,
    /// `bg_hover` (`#1F2532`): Hover state for channel items, buttons, dropdown rows
    pub hover: Hsla,
    /// `bg_hud` (`rgba(17, 20, 26, 0.82)`): Floating video HUD, top status pills, Stats overlay
    pub hud: Hsla,
    /// `border_subtle` (`#222834`): Panel dividers, default card borders (`1px`)
    pub border: Hsla,
    /// `border_strong` (`#323B4E`): Hover borders, modal frames, floating HUD borders
    pub border_strong: Hsla,
    /// `border_active` (`rgba(56, 189, 248, 0.45)`): Active channel card, focused input ring
    pub border_active: Hsla,
    /// `text_primary` (`#F8FAFC`): Active channel names, modal headings, primary labels
    pub text: Hsla,
    /// `text_secondary` (`#94A3B8`): Program titles, descriptions, secondary button labels
    pub text2: Hsla,
    /// `text_muted` (`#64748B`): Timestamps, technical metadata, input placeholders
    pub text3: Hsla,
    /// `accent_primary` (`#38BDF8` Cyan): Active states, `FHD` badges, progress bars, focus highlights
    pub accent: Hsla,
    /// `accent_secondary` (`#6366F1` Indigo): Paired with Cyan for brand/progress gradients
    pub accent_secondary: Hsla,
    /// `accent_4k` (`#F59E0B` Amber): `4K UHD` quality badges, favorite stars
    pub accent_4k: Hsla,
    /// `status_live` (`#10B981` Emerald): `LIVE` dot, `ONLINE` indicator, healthy buffer bar
    pub status_live: Hsla,
    /// `status_rec` (`#EF4444` Red): `REC` badge/dot, muted icon, window close hover
    pub status_rec: Hsla,
    pub link: Hsla,
    pub chip: Hsla,
    pub chip_active_bg: Hsla,
    pub chip_active_fg: Hsla,
}

impl Global for Pal {}

impl Pal {
    pub fn pressed(&self) -> Hsla {
        if self.dark {
            rgb(0x283041).into()
        } else {
            rgb(0xd4dae3).into()
        }
    }

    pub fn new(dark: bool, accent: u32) -> Self {
        // Align the default brand blue (`0x3EA6FF`) with the Obsidian Dark Native Cyan (`#38BDF8`)
        // while preserving any custom user-selected accent swatch.
        let resolved_accent = if accent == app_icon::BRAND {
            0x38BDF8
        } else {
            accent
        };
        let accent_hsla: Hsla = rgb(resolved_accent).into();
        if dark {
            let surface: Hsla = rgb(0x11141a).into();
            Self {
                dark,
                bg: rgb(0x090b0e).into(),
                surface,
                surface2: rgb(0x171b24).into(),
                hover: rgb(0x1f2532).into(),
                hud: surface.opacity(0.82),
                border: rgb(0x222834).into(),
                border_strong: rgb(0x323b4e).into(),
                border_active: accent_hsla.opacity(0.45),
                text: rgb(0xf8fafc).into(),
                text2: rgb(0x94a3b8).into(),
                text3: rgb(0x64748b).into(),
                accent: accent_hsla,
                accent_secondary: rgb(0x6366f1).into(),
                accent_4k: rgb(0xf59e0b).into(),
                status_live: rgb(0x10b981).into(),
                status_rec: rgb(0xef4444).into(),
                link: accent_hsla,
                chip: rgb(0x171b24).into(),
                chip_active_bg: accent_hsla.opacity(0.15),
                chip_active_fg: accent_hsla,
            }
        } else {
            let surface: Hsla = rgb(0xf4f6f9).into();
            Self {
                dark,
                bg: rgb(0xffffff).into(),
                surface,
                surface2: rgb(0xffffff).into(),
                hover: rgb(0xe7ecf3).into(),
                hud: Hsla::from(rgb(0x11141a)).opacity(0.82),
                border: rgb(0xdce2ec).into(),
                border_strong: rgb(0xb8c4d6).into(),
                border_active: accent_hsla.opacity(0.55),
                text: rgb(0x0f172a).into(),
                text2: rgb(0x475569).into(),
                text3: rgb(0x64748b).into(),
                accent: accent_hsla,
                accent_secondary: rgb(0x6366f1).into(),
                accent_4k: rgb(0xd97706).into(),
                status_live: rgb(0x059669).into(),
                status_rec: rgb(0xef4444).into(),
                link: rgb(0x0284c7).into(),
                chip: rgb(0xeef2f6).into(),
                chip_active_bg: accent_hsla.opacity(0.14),
                chip_active_fg: rgb(0x0284c7).into(),
            }
        }
    }
}

pub fn pal(cx: &App) -> Pal {
    *cx.global::<Pal>()
}

pub fn rem_size_for_scale(scale: f32) -> Pixels {
    px(16.0 * scale.clamp(crate::store::UI_SCALE_MIN, crate::store::UI_SCALE_MAX))
}

pub fn apply_theme(window: Option<&mut Window>, cx: &mut App) {
    let s = crate::store::settings_snapshot();
    let dark = match s.theme.as_str() {
        "light" => false,
        "system" => window
            .as_ref()
            .map(|w| {
                matches!(
                    w.appearance(),
                    WindowAppearance::Dark | WindowAppearance::VibrantDark
                )
            })
            .unwrap_or(true),
        _ => true,
    };
    let p = Pal::new(dark, s.accent);
    cx.set_global(p);
    let rem = rem_size_for_scale(s.ui_scale);
    gpui_kit::component::Theme::change(
        if dark {
            gpui_kit::component::ThemeMode::Dark
        } else {
            gpui_kit::component::ThemeMode::Light
        },
        window,
        cx,
    );
    gpui_kit::component::Theme::update(cx, |t| {
        t.caret = p.accent;
        t.ring = p.accent;
        t.selection = p.accent.opacity(0.35);
        t.font_size = rem;
    });
}

// ───────────────────────── icons ─────────────────────────

pub fn icon(name: &str) -> Svg {
    svg()
        .path(SharedString::from(format!("icons/{name}.svg")))
        .flex_none()
        .size_5()
}

// ───────────────────────── background work ─────────────────────────

pub fn try_blocking<T: Send + 'static>(
    f: impl FnOnce() -> T + Send + 'static,
) -> impl std::future::Future<Output = Result<T, ()>> {
    let (tx, rx) = futures::channel::oneshot::channel();
    let _ = std::thread::Builder::new()
        .name("streamtv-worker".into())
        .spawn(move || {
            let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
            if let Ok(val) = res {
                let _ = tx.send(val);
            }
        });
    async move { rx.await.map_err(|_| ()) }
}

pub fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> T + Send + 'static,
) -> impl std::future::Future<Output = T> {
    let fut = try_blocking(f);
    async move {
        match fut.await {
            Ok(v) => v,
            Err(()) => futures::future::pending::<T>().await,
        }
    }
}

// ───────────────────────── HTTP client for gpui img() ─────────────────────────

type HttpJob = (
    String,
    futures::channel::oneshot::Sender<anyhow::Result<Vec<u8>>>,
);

const UREQ_HTTP_MAX_BYTES: u64 = 4 * 1024 * 1024;
const UREQ_HTTP_WORKERS: usize = 4;
const UREQ_HTTP_MAX_QUEUE: usize = 128;

fn enqueue_http_fetch(
    uri: String,
    tx: futures::channel::oneshot::Sender<anyhow::Result<Vec<u8>>>,
) {
    use parking_lot::{Condvar, Mutex};
    use std::collections::VecDeque;
    use std::sync::OnceLock;

    struct Pool {
        queue: Mutex<VecDeque<HttpJob>>,
        cv: Condvar,
    }

    static POOL: OnceLock<Arc<Pool>> = OnceLock::new();
    let pool = POOL.get_or_init(|| {
        let p = Arc::new(Pool {
            queue: Mutex::new(VecDeque::new()),
            cv: Condvar::new(),
        });
        for i in 0..UREQ_HTTP_WORKERS {
            let p = p.clone();
            let _ = std::thread::Builder::new()
                .name(format!("streamtv-http-{i}"))
                .spawn(move || loop {
                    let job = {
                        let mut q = p.queue.lock();
                        while q.is_empty() {
                            p.cv.wait(&mut q);
                        }
                        q.pop_front()
                    };
                    let Some((url, reply)) = job else { continue };
                    if reply.is_canceled() {
                        continue;
                    }
                    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        crate::http::get_image_bytes(&url, UREQ_HTTP_MAX_BYTES)
                    }))
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("image fetch worker panicked")));
                    let _ = reply.send(res);
                });
        }
        p
    });

    let mut q = pool.queue.lock();
    q.retain(|(_, s)| !s.is_canceled());
    if q.len() >= UREQ_HTTP_MAX_QUEUE {
        let _ = tx.send(Err(anyhow::anyhow!("HTTP image queue full")));
        return;
    }
    q.push_back((uri, tx));
    pool.cv.notify_one();
}

pub struct UreqHttp {
    ua: http_client::http::HeaderValue,
}

impl UreqHttp {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            ua: http_client::http::HeaderValue::from_static(crate::http::BROWSER_UA),
        })
    }
}

impl http_client::HttpClient for UreqHttp {
    fn user_agent(&self) -> Option<&http_client::http::HeaderValue> {
        Some(&self.ua)
    }

    fn proxy(&self) -> Option<&http_client::Url> {
        None
    }

    fn send(
        &self,
        req: http_client::Request<http_client::AsyncBody>,
    ) -> futures::future::BoxFuture<
        'static,
        anyhow::Result<http_client::Response<http_client::AsyncBody>>,
    > {
        let uri = req.uri().to_string();
        Box::pin(async move {
            let (tx, rx) = futures::channel::oneshot::channel();
            enqueue_http_fetch(uri, tx);
            let bytes = rx
                .await
                .map_err(|_| anyhow::anyhow!("HTTP image worker unavailable"))??;
            Ok(http_client::Response::builder()
                .status(200)
                .body(http_client::AsyncBody::from(bytes))?)
        })
    }
}

// ───────────────────────── toasts ─────────────────────────

#[derive(Clone)]
pub struct Toast {
    pub id: u64,
    pub text: SharedString,
}

#[derive(Default)]
pub struct Toasts {
    pub items: Vec<Toast>,
    pub next: u64,
}

impl Global for Toasts {}

pub fn toast(cx: &mut App, text: impl Into<SharedString>) {
    let t = cx.default_global::<Toasts>();
    t.next += 1;
    let id = t.next;
    t.items.push(Toast {
        id,
        text: text.into(),
    });
    if t.items.len() > 4 {
        t.items.remove(0);
    }
    cx.refresh_windows();
    cx.spawn(async move |cx| {
        cx.background_executor()
            .timer(std::time::Duration::from_millis(2500))
            .await;
        cx.update(|cx| {
            cx.default_global::<Toasts>().items.retain(|x| x.id != id);
            cx.refresh_windows();
        });
    })
    .detach();
}

// ───────────────────────── small builders ─────────────────────────

pub fn icon_button(id: impl Into<ElementId>, name: &str, cx: &App) -> Stateful<Div> {
    let p = pal(cx);
    div()
        .id(id.into())
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(28.))
        .rounded(px(6.))
        .cursor_pointer()
        .text_color(p.text2)
        .hover(move |s| s.bg(p.hover).text_color(p.text))
        .active(move |s| s.bg(p.pressed()))
        .child(icon(name).size(px(15.)).text_color(p.text2))
}

pub fn pill(
    id: impl Into<ElementId>,
    icon_name: Option<&str>,
    label: impl Into<SharedString>,
    cx: &App,
) -> Stateful<Div> {
    let p = pal(cx);
    let label: SharedString = label.into();
    let translated = crate::i18n::t(&label);
    let label = if translated != label.as_ref() {
        SharedString::from(translated.to_owned())
    } else {
        label
    };
    div()
        .id(id.into())
        .flex()
        .flex_none()
        .items_center()
        .gap_1p5()
        .h(px(28.))
        .px(px(10.))
        .rounded(px(6.))
        .bg(p.chip)
        .border_1()
        .border_color(p.border)
        .cursor_pointer()
        .text_size(px(12.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(p.text)
        .hover(move |s| s.bg(p.hover).border_color(p.border_strong))
        .active(move |s| s.bg(p.pressed()))
        .when_some(icon_name.map(str::to_string), |d, n| {
            d.child(icon(&n).size(px(14.)).text_color(p.text2))
        })
        .when(!label.is_empty(), |d| d.child(label))
}

pub fn spinner(cx: &App) -> impl IntoElement {
    let p = pal(cx);
    div().flex().justify_center().child(
        icon("loader-circle")
            .size_6()
            .text_color(p.accent)
            .with_animation(
                "spin",
                Animation::new(std::time::Duration::from_millis(900)).repeat(),
                |svg, delta| svg.with_transformation(Transformation::rotate(percentage(delta))),
            ),
    )
}

pub fn logo(size: Pixels) -> Img {
    let accent = app_icon::icon_accent(crate::store::settings_snapshot().accent);
    img(SharedString::from(format!("brand/logo-{accent:06x}.svg")))
        .size(size)
        .flex_none()
}

/// 20×20 rounded (`5px`) gradient brand mark (`accent_secondary` → `accent_primary`) with dark play glyph.
pub fn brand_mark(cx: &App) -> Div {
    let p = pal(cx);
    div()
        .size(px(20.))
        .flex_none()
        .rounded(px(5.))
        .bg(linear_gradient(
            135.,
            linear_color_stop(p.accent_secondary, 0.),
            linear_color_stop(p.accent, 1.),
        ))
        .flex()
        .items_center()
        .justify_center()
        .child(icon("play-fill").size(px(11.)).text_color(rgb(0x090b0e)))
}

pub fn wordmark(cx: &App) -> Div {
    let p = pal(cx);
    div()
        .flex()
        .items_center()
        .gap(px(6.))
        .child(
            div()
                .text_size(px(12.5))
                .font_weight(FontWeight::BOLD)
                .text_color(p.text)
                .child("StreamTV"),
        )
        .child(
            div()
                .px(px(5.))
                .py(px(1.))
                .rounded(px(4.))
                .bg(p.accent.opacity(0.12))
                .border_1()
                .border_color(p.accent.opacity(0.28))
                .font_family(MONO_FONT)
                .text_size(px(10.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(p.accent)
                .child("GPUI"),
        )
}

#[cfg(test)]
mod tests {
    use super::rem_size_for_scale;
    use gpui_kit::px;

    #[test]
    fn rem_size_clamps_and_scales_base_16() {
        assert_eq!(rem_size_for_scale(0.25), px(8.0));
        assert_eq!(rem_size_for_scale(0.5), px(8.0));
        assert_eq!(rem_size_for_scale(1.0), px(16.0));
        assert_eq!(rem_size_for_scale(1.5), px(24.0));
        assert_eq!(rem_size_for_scale(2.0), px(24.0));
    }
}

