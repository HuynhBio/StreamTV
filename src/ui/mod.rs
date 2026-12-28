pub mod app;
pub mod app_icon;
pub mod image_cache;
#[allow(dead_code)]
pub mod motion;
pub mod pages;
pub mod pip;
pub mod preset;
pub mod preview;
pub mod slot;
#[cfg(any(target_os = "linux", target_os = "windows"))]
mod topbar_drag;
pub mod widgets;

use gpui_kit::*;
pub use gpui_kit::prelude::*;
pub use preset::{
    COLOR_SCHEMES, GlassTint, PresetLayout, ThemeExportFile, TilingPalette, UiPreset,
};
use std::sync::Arc;

pub const UI_FONT: &str = "Inter";
pub const MONO_FONT: &str = "JetBrains Mono";

// ───────────────────────── palette ─────────────────────────

#[derive(Clone, Copy)]
#[allow(dead_code)]
pub struct Pal {
    pub dark: bool,
    pub preset: UiPreset,
    pub glass_tint: GlassTint,
    pub tiling_palette: TilingPalette,
    pub layout: PresetLayout,
    /// `bg_base`: Deepest background (inputs, scrollbar tracks, progress tracks)
    pub bg: Hsla,
    /// `bg_surface`: Primary chrome (Titlebar, Left Sidebar, Right EPG Drawer)
    pub surface: Hsla,
    /// `bg_elevated`: Active cards, elevated buttons, modal containers
    pub surface2: Hsla,
    /// `bg_hover`: Hover state for channel items, buttons, dropdown rows
    pub hover: Hsla,
    /// `bg_hud`: Floating video HUD, top status pills, Stats overlay
    pub hud: Hsla,
    /// `border_subtle`: Panel dividers, default card borders (`1px`)
    pub border: Hsla,
    /// `border_strong`: Hover borders, modal frames, floating HUD borders
    pub border_strong: Hsla,
    /// `border_active`: Active channel card, focused input ring
    pub border_active: Hsla,
    /// `text_primary`: Active channel names, modal headings, primary labels
    pub text: Hsla,
    /// `text_secondary`: Program titles, descriptions, secondary button labels
    pub text2: Hsla,
    /// `text_muted`: Timestamps, technical metadata, input placeholders
    pub text3: Hsla,
    /// `accent_primary`: Active states, `FHD` badges, progress bars, focus highlights
    pub accent: Hsla,
    /// `accent_secondary`: Paired with primary for brand/progress gradients
    pub accent_secondary: Hsla,
    /// `accent_4k`: `4K UHD` quality badges, favorite stars
    pub accent_4k: Hsla,
    /// `status_live`: `LIVE` dot, `ONLINE` indicator, healthy buffer bar
    pub status_live: Hsla,
    /// `status_rec`: `REC` badge/dot, muted icon, window close hover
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
            match self.preset {
                UiPreset::Glass => hsla(0., 0., 1., 0.16),
                UiPreset::Matte => rgb(0x2a2e39).into(),
                UiPreset::Tiling => match self.tiling_palette {
                    TilingPalette::Catppuccin => rgb(0x45475a).into(),
                    TilingPalette::TokyoNight => rgb(0x3b4261).into(),
                },
                UiPreset::Obsidian => rgb(0x283041).into(),
            }
        } else {
            rgb(0xd4dae3).into()
        }
    }

    pub fn new(
        dark: bool,
        accent: u32,
        preset: UiPreset,
        glass_tint: GlassTint,
        tiling_palette: TilingPalette,
    ) -> Self {
        let layout = PresetLayout::for_preset(preset);
        let is_default_accent = accent == app_icon::BRAND;

        if !dark {
            let resolved_accent = if is_default_accent {
                match preset {
                    UiPreset::Matte => 0x5E6AD2,
                    UiPreset::Tiling => 0x7AA2F7,
                    _ => 0x0284C7,
                }
            } else {
                accent
            };
            let accent_hsla: Hsla = rgb(resolved_accent).into();
            let surface: Hsla = rgb(0xf4f6f9).into();
            return Self {
                dark,
                preset,
                glass_tint,
                tiling_palette,
                layout,
                bg: rgb(0xffffff).into(),
                surface,
                surface2: rgb(0xffffff).into(),
                hover: rgb(0xe7ecf3).into(),
                hud: Hsla::from(rgb(0x11141a)).opacity(0.84),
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
                chip_active_fg: accent_hsla,
            };
        }

        match preset {
            UiPreset::Obsidian => {
                let resolved_accent = if is_default_accent { 0x38BDF8 } else { accent };
                let accent_hsla: Hsla = rgb(resolved_accent).into();
                let surface: Hsla = rgb(0x11141a).into();
                Self {
                    dark,
                    preset,
                    glass_tint,
                    tiling_palette,
                    layout,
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
            }
            UiPreset::Glass => {
                let resolved_accent = if is_default_accent { 0x38BDF8 } else { accent };
                let accent_hsla: Hsla = rgb(resolved_accent).into();
                let (bg_hex, surf_hex, surf2_hex, hover_hex, hud_alpha) = match glass_tint {
                    GlassTint::Obsidian => (
                        0x080a0f_u32,
                        0x0e1117_u32,
                        0x161b24_u32,
                        0x1f2633_u32,
                        0.86_f32,
                    ),
                    GlassTint::Midnight => (
                        0x090e1c_u32,
                        0x0f172a_u32,
                        0x17223a_u32,
                        0x21304f_u32,
                        0.84_f32,
                    ),
                    GlassTint::Adaptive => (
                        0x0b0f18_u32,
                        0x131822_u32,
                        0x1b2230_u32,
                        0x252e40_u32,
                        0.84_f32,
                    ),
                };
                // Keep panels 100% opaque so only the gaps between panels are transparent.
                let surface: Hsla = rgb(surf_hex).into();
                let hud = surface.opacity(hud_alpha);
                Self {
                    dark,
                    preset,
                    glass_tint,
                    tiling_palette,
                    layout,
                    bg: rgb(bg_hex).into(),
                    surface,
                    surface2: rgb(surf2_hex).into(),
                    hover: rgb(hover_hex).into(),
                    hud,
                    border: hsla(0., 0., 1., 0.10),
                    border_strong: hsla(0., 0., 1., 0.18),
                    border_active: accent_hsla.opacity(0.50),
                    text: rgb(0xf8fafc).into(),
                    text2: rgb(0xcbd5e1).into(),
                    text3: rgb(0x94a3b8).into(),
                    accent: accent_hsla,
                    accent_secondary: rgb(0x818cf8).into(),
                    accent_4k: rgb(0xfbbf24).into(),
                    status_live: rgb(0x34d399).into(),
                    status_rec: rgb(0xfb7185).into(),
                    link: accent_hsla,
                    chip: rgb(surf2_hex).into(),
                    chip_active_bg: accent_hsla.opacity(0.18),
                    chip_active_fg: accent_hsla,
                }
            }
            UiPreset::Matte => {
                let resolved_accent = if is_default_accent { 0x5E6AD2 } else { accent };
                let accent_hsla: Hsla = rgb(resolved_accent).into();
                let surface: Hsla = rgb(0x181a20).into();
                Self {
                    dark,
                    preset,
                    glass_tint,
                    tiling_palette,
                    layout,
                    bg: rgb(0x111216).into(),
                    surface,
                    surface2: rgb(0x1f222a).into(),
                    hover: rgb(0x252933).into(),
                    hud: surface.opacity(0.94),
                    border: hsla(0., 0., 1., 0.06),
                    border_strong: hsla(0., 0., 1., 0.12),
                    border_active: accent_hsla.opacity(0.52),
                    text: rgb(0xf1f5f9).into(),
                    text2: rgb(0x94a3b8).into(),
                    text3: rgb(0x64748b).into(),
                    accent: accent_hsla,
                    accent_secondary: rgb(0x6e7ae2).into(),
                    accent_4k: rgb(0xf59e0b).into(),
                    status_live: rgb(0x10b981).into(),
                    status_rec: rgb(0xef4444).into(),
                    link: accent_hsla,
                    chip: rgb(0x1f222a).into(),
                    chip_active_bg: accent_hsla.opacity(0.16),
                    chip_active_fg: accent_hsla,
                }
            }
            UiPreset::Tiling => match tiling_palette {
                TilingPalette::Catppuccin => {
                    let resolved_accent = if is_default_accent { 0xCBA6F7 } else { accent };
                    let accent_hsla: Hsla = rgb(resolved_accent).into();
                    let surface: Hsla = rgb(0x181825).into();
                    Self {
                        dark,
                        preset,
                        glass_tint,
                        tiling_palette,
                        layout,
                        bg: rgb(0x11111b).into(),
                        surface,
                        surface2: rgb(0x1e1e2e).into(),
                        hover: rgb(0x313244).into(),
                        hud: surface.opacity(0.90),
                        border: rgb(0x313244).into(),
                        border_strong: rgb(0x45475a).into(),
                        border_active: accent_hsla.opacity(0.85),
                        text: rgb(0xcdd6f4).into(),
                        text2: rgb(0xa6adc8).into(),
                        text3: rgb(0x7f849c).into(),
                        accent: accent_hsla,
                        accent_secondary: rgb(0x89b4fa).into(),
                        accent_4k: rgb(0xf9e2af).into(),
                        status_live: rgb(0xa6e3a1).into(),
                        status_rec: rgb(0xf38ba8).into(),
                        link: accent_hsla,
                        chip: rgb(0x1e1e2e).into(),
                        chip_active_bg: accent_hsla.opacity(0.18),
                        chip_active_fg: accent_hsla,
                    }
                }
                TilingPalette::TokyoNight => {
                    let resolved_accent = if is_default_accent { 0x7AA2F7 } else { accent };
                    let accent_hsla: Hsla = rgb(resolved_accent).into();
                    let surface: Hsla = rgb(0x16161e).into();
                    Self {
                        dark,
                        preset,
                        glass_tint,
                        tiling_palette,
                        layout,
                        bg: rgb(0x13141c).into(),
                        surface,
                        surface2: rgb(0x1a1b26).into(),
                        hover: rgb(0x292e42).into(),
                        hud: surface.opacity(0.90),
                        border: rgb(0x292e42).into(),
                        border_strong: rgb(0x3b4261).into(),
                        border_active: accent_hsla.opacity(0.85),
                        text: rgb(0xc0caf5).into(),
                        text2: rgb(0x787c99).into(),
                        text3: rgb(0x565f89).into(),
                        accent: accent_hsla,
                        accent_secondary: rgb(0xbb9af7).into(),
                        accent_4k: rgb(0xe0af68).into(),
                        status_live: rgb(0x9ece6a).into(),
                        status_rec: rgb(0xf7768e).into(),
                        link: accent_hsla,
                        chip: rgb(0x1a1b26).into(),
                        chip_active_bg: accent_hsla.opacity(0.18),
                        chip_active_fg: accent_hsla,
                    }
                }
            },
        }
    }
    pub fn apply_custom_colors(&mut self, c: &crate::store::CustomColors) {
        if c.is_empty() {
            return;
        }
        if let Some(hex) = c.bg {
            self.bg = rgb(hex).into();
        }
        if let Some(hex) = c.surface {
            let s: Hsla = rgb(hex).into();
            self.surface = s;
            self.hud = s.opacity(0.86);
        }
        if let Some(hex) = c.surface2 {
            let s2: Hsla = rgb(hex).into();
            self.surface2 = s2;
            self.chip = s2;
        }
        if let Some(hex) = c.text {
            self.text = rgb(hex).into();
        }
        if c.surface2.is_some() || c.surface.is_some() {
            self.hover = blend_color(self.surface2, self.text, 0.12);
        }
        if let Some(hex) = c.border {
            let bd: Hsla = rgb(hex).into();
            self.border = bd;
            self.border_strong = blend_color(bd, self.text, 0.16);
        }
        if c.text.is_some() || c.surface.is_some() {
            self.text2 = blend_color(self.text, self.surface, 0.34);
            self.text3 = blend_color(self.text, self.surface, 0.56);
        }
        if let Some(hex) = c.accent {
            let ac: Hsla = rgb(hex).into();
            self.accent = ac;
            self.link = ac;
            self.border_active = ac.opacity(0.48);
            self.chip_active_bg = ac.opacity(0.16);
            self.chip_active_fg = ac;
        }
    }
}

fn blend_color(a: Hsla, b: Hsla, t: f32) -> Hsla {
    let ra = a.to_rgb();
    let rb = b.to_rgb();
    let inv = 1.0 - t;
    Rgba {
        r: ra.r * inv + rb.r * t,
        g: ra.g * inv + rb.g * t,
        b: ra.b * inv + rb.b * t,
        a: ra.a * inv + rb.a * t,
    }
    .into()
}

pub fn hsla_to_hex(c: Hsla) -> u32 {
    let rgba = c.to_rgb();
    let r = (rgba.r.clamp(0.0, 1.0) * 255.0).round() as u32;
    let g = (rgba.g.clamp(0.0, 1.0) * 255.0).round() as u32;
    let b = (rgba.b.clamp(0.0, 1.0) * 255.0).round() as u32;
    (r << 16) | (g << 8) | b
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
    let active_custom = s.active_custom_layout_ref();
    let preset = UiPreset::from_id(
        active_custom
            .map(|l| l.base_preset.as_str())
            .unwrap_or(&s.ui_preset),
    );
    let glass_tint = GlassTint::from_id(
        active_custom
            .map(|l| l.glass_tint.as_str())
            .unwrap_or(&s.glass_tint),
    );
    let tiling_palette = TilingPalette::from_id(
        active_custom
            .map(|l| l.tiling_palette.as_str())
            .unwrap_or(&s.tiling_palette),
    );
    let mut p = Pal::new(dark, s.accent, preset, glass_tint, tiling_palette);
    p.apply_custom_colors(&s.effective_custom_colors());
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
        if matches!(preset, UiPreset::Glass | UiPreset::Tiling) {
            t.tokens.background = transparent_black().into();
            t.window_border = transparent_black();
        }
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
        .rounded(p.layout.btn_radius)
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

