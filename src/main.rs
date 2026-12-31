#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

mod assets;
mod display;
mod external;
mod http;
mod i18n;
mod idle_inhibit;
mod iptv;
#[cfg(windows)]
mod media_controls;
#[cfg(target_os = "linux")]
mod media_session;
#[cfg(target_os = "linux")]
mod mpris;
mod perf;
mod player;
mod shortcuts;
mod store;
mod theme;
#[cfg(windows)]
mod tray;
mod ui;

use gpui::*;

/// Window placement from the last session (bounds, display, maximized), or a
/// centered default sized to the primary display.
fn saved_window_placement(cx: &App) -> (WindowBounds, Option<DisplayId>) {
    if let Some(v) = store::load_window_placement_json()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
    {
        let f = |k: &str| v.get(k).and_then(|x| x.as_f64()).unwrap_or(0.0) as f32;
        let (x, y, w, h) = (f("x"), f("y"), f("w"), f("h"));
        if x.is_finite() && y.is_finite() && w.is_finite() && h.is_finite() && w >= 640.0 && h >= 400.0
        {
            let b = Bounds::new(point(px(x), px(y)), size(px(w), px(h)));
            let saved_display = v.get("display").and_then(|d| d.as_str());
            let display = cx
                .displays()
                .into_iter()
                .filter(|d| d.bounds().intersects(&b))
                .max_by_key(|d| {
                    let matches_saved = saved_display
                        .is_some_and(|saved| d.uuid().is_ok_and(|id| id.to_string() == saved));
                    (d.bounds().contains(&b.center()), matches_saved)
                });
            if let Some(display) = display {
                let bounds = if v
                    .get("maximized")
                    .and_then(|m| m.as_bool())
                    .unwrap_or(false)
                {
                    WindowBounds::Maximized(b)
                } else {
                    WindowBounds::Windowed(b)
                };
                return (bounds, Some(display.id()));
            }
        }
    }
    let display = cx
        .primary_display()
        .map(|d| d.bounds().size)
        .unwrap_or(size(px(1440.), px(900.)));
    let sz = size(
        (display.width * 0.80).min(px(1440.)),
        (display.height * 0.82).min(px(900.)),
    );
    (WindowBounds::Windowed(Bounds::centered(None, sz, cx)), None)
}

pub fn save_window_bounds(window: &Window, cx: &App) {
    let (b, maximized) = match window.window_bounds() {
        WindowBounds::Windowed(b) => (b, false),
        WindowBounds::Maximized(b) => (b, true),
        WindowBounds::Fullscreen(b) => (b, false),
    };
    let (x, y, w, h) = (
        f32::from(b.origin.x),
        f32::from(b.origin.y),
        f32::from(b.size.width),
        f32::from(b.size.height),
    );
    if !x.is_finite() || !y.is_finite() || !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0
    {
        return;
    }
    let display = window
        .display(cx)
        .and_then(|d| d.uuid().ok())
        .map(|id| id.to_string());
    let v = serde_json::json!({
        "x": x, "y": y,
        "w": w, "h": h,
        "maximized": maximized,
        "display": display,
    });
    store::save_window_placement_json(&v.to_string());
}

fn current_platform() -> std::rc::Rc<dyn Platform> {
    #[cfg(target_os = "windows")]
    {
        std::rc::Rc::new(
            gpui_windows::WindowsPlatform::new(false).expect("failed to initialize Windows platform"),
        )
    }
    #[cfg(target_os = "linux")]
    {
        gpui_linux::current_platform(false)
    }
}

fn main() {
    perf::mark("main");
    // Ensure local connections bypass user-configured HTTP proxies.
    // SAFETY: Called at startup before any background threads are spawned.
    unsafe {
        std::env::set_var("no_proxy", "127.0.0.1,localhost,::1");
        std::env::set_var("NO_PROXY", "127.0.0.1,localhost,::1");
    }
    store::init_settings_only();
    display::choose();
    perf::init();
    perf::mark("store+display");

    Application::with_platform(current_platform())
        .with_assets(assets::Assets)
        .with_http_client(ui::UreqHttp::new())
        .run(|cx: &mut App| {
            perf::mark("gpui running");
            i18n::apply_component_locale();
            ui::apply_theme(None, cx);
            let window_background = ui::window_background_for_pal(ui::pal(cx));
            player::controller::init(cx);
            perf::mark("player init");

            let (window_bounds, display_id) = saved_window_placement(cx);
            let opts = WindowOptions {
                app_id: Some("streamtv".into()),
                window_bounds: Some(window_bounds),
                display_id,
                window_background,
                window_decorations: Some(WindowDecorations::Client),
                titlebar: Some(TitlebarOptions {
                    title: Some("StreamTV".into()),
                    appears_transparent: true,
                    ..Default::default()
                }),
                window_min_size: Some(size(px(720.), px(480.))),
                inactive_frame_interval: None,
                low_power_frame_interval: None,
                ..Default::default()
            };
            cx.open_window(opts, |window, cx| {
                ui::apply_theme(Some(window), cx);
                #[cfg(windows)]
                media_controls::init(window, cx);
                #[cfg(target_os = "linux")]
                mpris::init(cx);
                let app = cx.new(|cx| ui::app::AppView::new(window, cx));
                cx.new(|cx| ui::app::Shell::new(app, window, cx))
            })
            .expect("failed to open window");
            perf::mark("window open");
            ui::app_icon::apply(cx);
            player::mpv::prewarm_library_async();

            // Initialize SQLite and run schema migrations off the UI thread after window creation.
            cx.spawn(async move |cx| {
                cx.background_executor()
                    .spawn(async {
                        store::init_db();
                    })
                    .await;
                cx.update(|cx| {
                    perf::mark("db ready");
                    ui::app::notify_db_ready(cx);
                });
            })
            .detach();

            cx.on_window_closed(|cx, id| {
                ui::pip::window_closed(id, cx);
                ui::preview::window_closed(id, cx);
                ui::slot::remove_window(id, cx);
                let pip = ui::pip::handle(cx);
                let preview = ui::preview::handle(cx);
                if cx
                    .windows()
                    .iter()
                    .all(|w| Some(*w) == pip || Some(*w) == preview)
                {
                    idle_inhibit::release(cx);
                    cx.quit();
                }
            })
            .detach();
            cx.on_app_quit(|cx| {
                if let Some(h) = ui::preview::handle(cx) {
                    ui::preview::window_closed(h.window_id(), cx);
                }
                player::controller::player(cx).update(cx, |p, cx| p.stop(cx));
                idle_inhibit::release(cx);
                iptv::record::shutdown_all_jobs();
                iptv::acestream::shutdown_managed_engine();
                std::future::ready(())
            })
            .detach();
        });
}

