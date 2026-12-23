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

// ───────────────────────── palette ─────────────────────────

#[derive(Clone, Copy)]
#[allow(dead_code)]
pub struct Pal {
    pub dark: bool,
    pub bg: Hsla,
    pub surface: Hsla,
    pub surface2: Hsla,
    pub hover: Hsla,
    pub border: Hsla,
    pub text: Hsla,
    pub text2: Hsla,
    pub text3: Hsla,
    pub accent: Hsla,
    pub link: Hsla,
    pub chip: Hsla,
    pub chip_active_bg: Hsla,
    pub chip_active_fg: Hsla,
}

impl Global for Pal {}

impl Pal {
    pub fn pressed(&self) -> Hsla {
        if self.dark {
            rgb(0x4a4a4a).into()
        } else {
            rgb(0xd4d4d4).into()
        }
    }

    pub fn new(dark: bool, accent: u32) -> Self {
        if dark {
            Self {
                dark,
                bg: rgb(0x0f0f0f).into(),
                surface: rgb(0x1b1b1b).into(),
                surface2: rgb(0x242424).into(),
                hover: rgb(0x333333).into(),
                border: rgb(0x2c2c2c).into(),
                text: rgb(0xf1f1f1).into(),
                text2: rgb(0xaaaaaa).into(),
                text3: rgb(0x717171).into(),
                accent: rgb(accent).into(),
                link: rgb(0x3ea6ff).into(),
                chip: rgb(0x272727).into(),
                chip_active_bg: rgb(0xf1f1f1).into(),
                chip_active_fg: rgb(0x0f0f0f).into(),
            }
        } else {
            Self {
                dark,
                bg: rgb(0xffffff).into(),
                surface: rgb(0xf3f4f6).into(),
                surface2: rgb(0xffffff).into(),
                hover: rgb(0xe5e7eb).into(),
                border: rgb(0xe0e0e0).into(),
                text: rgb(0x0f0f0f).into(),
                text2: rgb(0x606060).into(),
                text3: rgb(0x909090).into(),
                accent: rgb(accent).into(),
                link: rgb(0x065fd4).into(),
                chip: rgb(0xf2f2f2).into(),
                chip_active_bg: rgb(0x0f0f0f).into(),
                chip_active_fg: rgb(0xffffff).into(),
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
            .timer(std::time::Duration::from_secs(4))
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
        .size_9()
        .rounded_full()
        .cursor_pointer()
        .text_color(p.text)
        .hover(move |s| s.bg(p.hover))
        .active(move |s| s.bg(p.pressed()))
        .child(icon(name).size_4().text_color(p.text))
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
        .gap_2()
        .h_8()
        .px_3()
        .rounded_full()
        .bg(p.chip)
        .cursor_pointer()
        .text_sm()
        .font_weight(FontWeight::MEDIUM)
        .text_color(p.text)
        .hover(move |s| s.bg(p.hover))
        .active(move |s| s.bg(p.pressed()))
        .when_some(icon_name.map(str::to_string), |d, n| {
            d.child(icon(&n).size_4().text_color(p.text))
        })
        .when(!label.is_empty(), |d| d.child(label))
}

pub fn spinner(cx: &App) -> impl IntoElement {
    let p = pal(cx);
    div().flex().justify_center().child(
        icon("loader-circle")
            .size_8()
            .text_color(p.text2)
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

pub fn wordmark(cx: &App) -> Div {
    let p = pal(cx);
    div()
        .flex()
        .items_baseline()
        .gap(px(2.))
        .text_base()
        .font_weight(FontWeight::BOLD)
        .child(div().text_color(p.text).child("Stream"))
        .child(div().text_color(p.accent).child("TV"))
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

