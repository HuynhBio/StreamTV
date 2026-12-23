//! Minimal IPTV application shell: custom titlebar, channel sidebar, video slot, settings, and shortcuts.
use super::pages::settings::SettingsPage;
use super::*;
use crate::i18n::{t, tf};
use crate::iptv::loader;
use crate::iptv::merge::SourceMode;
use crate::iptv::store::{self as iptv_store, ChannelQuery, ChannelRecord, SourceRecord};
use crate::player::aspect;
use crate::player::controller::{KeyboardFeedback, player};
use crate::player::view::PlayerView;
use crate::shortcuts::{self, Action};
use crate::store;
use gpui_kit::component::input::{Input, InputEvent, InputState};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    Tv,
    Settings,
}

#[derive(Clone, Copy, Default)]
pub struct UiState {
    pub fullscreen: bool,
    pub sidebar_open: bool,
}
impl Global for UiState {}

pub struct AppHandle(pub WeakEntity<AppView>);
impl Global for AppHandle {}

pub fn toggle_fullscreen(window: &mut Window, cx: &mut App) {
    window.toggle_fullscreen();
    let fs = window.is_fullscreen();
    cx.default_global::<UiState>().fullscreen = fs;
    if let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) {
        app.update(cx, |_, cx| cx.notify());
    }
}

pub fn restore_window(window: &mut Window) {
    #[cfg(windows)]
    {
        let _ = crate::tray::restore(window);
    }
    #[cfg(not(windows))]
    let _ = window;
}

/// Top-level window shell hosting `AppView` and the `SlotFollower` video surface
/// so video frame updates only repaint `PlayerView` without rebuilding `AppView`.
pub struct Shell {
    app: Entity<AppView>,
    player_view: Entity<PlayerView>,
    _bounds: Subscription,
    save_bounds: Option<Task<()>>,
}

impl Shell {
    pub fn new(app: Entity<AppView>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let pl = player(cx);
        let player_view = cx.new(|cx| PlayerView::new(pl, cx));
        cx.set_global(slot::PlayerSlot::default());
        cx.set_global(UiState {
            fullscreen: window.is_fullscreen(),
            sidebar_open: true,
        });
        crate::idle_inhibit::set_main_window(cx, window);
        crate::ui::pip::set_main_display(window, cx);

        let _bounds = cx.observe_window_bounds(window, |this: &mut Shell, window, cx| {
            crate::ui::pip::set_main_display(window, cx);
            let fs = window.is_fullscreen();
            let ui = cx.default_global::<UiState>();
            if ui.fullscreen != fs {
                ui.fullscreen = fs;
                this.app.update(cx, |_, cx| cx.notify());
            }
            #[cfg(windows)]
            {
                let hidden = crate::tray::is_hidden(window);
                crate::idle_inhibit::set_main_visible(cx, !hidden);
            }
            this.save_bounds = Some(cx.spawn_in(window, async move |_, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(350))
                    .await;
                let _ = cx.update(|window, cx| crate::save_window_bounds(window, cx));
            }));
        });

        Self {
            app,
            player_view,
            _bounds,
            save_bounds: None,
        }
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::display::mark_drawn();
        let route = self.app.read(cx).route;
        let toasts = cx.default_global::<Toasts>().items.clone();
        let p = pal(cx);

        div()
            .relative()
            .size_full()
            .bg(p.bg)
            .text_color(p.text)
            .child(self.app.clone())
            .when(route == Route::Tv, |d| {
                d.child(pip::main_surface(&self.player_view, window, cx))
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
    url_input: Entity<InputState>,
    search_input: Entity<InputState>,
    import_mode: SourceMode,
    importing: bool,
    sources: Vec<SourceRecord>,
    channels: Vec<ChannelRecord>,
    channels_scroll: ScrollHandle,
    settings_page: Option<Entity<SettingsPage>>,
    _subs: Vec<Subscription>,
}

impl AppView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.set_global(AppHandle(cx.entity().downgrade()));
        let _ = image_cache::init(cx);

        let url_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t("Playlist or stream URL (http://, https://…)"))
        });
        let search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t("Search channels…"))
        });

        let mut subs = Vec::new();
        subs.push(cx.subscribe_in(
            &url_input,
            window,
            |this: &mut Self, st, ev: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    let url = st.read(cx).value().trim().to_string();
                    if !url.is_empty() {
                        this.submit_url(url, window, cx);
                    }
                }
            },
        ));
        subs.push(cx.subscribe_in(
            &search_input,
            window,
            |this: &mut Self, _, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    this.reload_channels(cx);
                }
            },
        ));

        let focus = cx.focus_handle();
        window.focus(&focus, cx);

        let sources = iptv_store::list_sources();
        let channels = iptv_store::query_channels(&ChannelQuery::default());

        Self {
            route: Route::Tv,
            focus,
            url_input,
            search_input,
            import_mode: SourceMode::Merge,
            importing: false,
            sources,
            channels,
            channels_scroll: ScrollHandle::new(),
            settings_page: None,
            _subs: subs,
        }
    }

    fn reload_channels(&mut self, cx: &mut Context<Self>) {
        let q_text = self.search_input.read(cx).value().to_string();
        self.sources = iptv_store::list_sources();
        self.channels = iptv_store::query_channels(&ChannelQuery {
            search: &q_text,
            ..Default::default()
        });
        cx.notify();
    }

    fn submit_url(&mut self, url: String, window: &mut Window, cx: &mut Context<Self>) {
        let lower = url.to_ascii_lowercase();
        let is_playlist = lower.ends_with(".m3u")
            || lower.ends_with(".txt")
            || lower.contains("playlist")
            || lower.contains("get.php");
        if is_playlist {
            self.import_url(url, cx);
        } else {
            player(cx).update(cx, |pl, cx| pl.play_url(url, None, cx));
        }
        window.focus(&self.focus, cx);
    }

    fn import_url(&mut self, url: String, cx: &mut Context<Self>) {
        if self.importing {
            return;
        }
        self.importing = true;
        let mode = self.import_mode;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = blocking(move || loader::import_remote_url(&url, None, mode)).await;
            let _ = this.update(cx, |app, cx| {
                app.importing = false;
                match res {
                    Ok(summary) => {
                        toast(
                            cx,
                            tf!(
                                "Loaded {0} ({1} entries, {2} channels)",
                                summary.source_name,
                                summary.parsed_entries,
                                summary.total_channels
                            ),
                        );
                        app.reload_channels(cx);
                    }
                    Err(e) => {
                        toast(cx, tf!("Playlist import failed: {0}", e));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn pick_local_playlists(&mut self, cx: &mut Context<Self>) {
        if self.importing {
            return;
        }
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(t("Import M3U / M3U8 / TXT playlist").into()),
        });
        let mode = self.import_mode;
        cx.spawn(async move |this, cx| {
            let paths = rx
                .await
                .ok()
                .and_then(|r| r.ok())
                .flatten()
                .unwrap_or_default();
            if paths.is_empty() {
                return;
            }
            let _ = this.update(cx, |app, cx| {
                app.importing = true;
                cx.notify();
            });
            let res = blocking(move || -> anyhow::Result<(usize, usize)> {
                let mut total_entries = 0usize;
                let mut total_channels = 0usize;
                for path in paths {
                    let s = loader::import_local_file(&path, None, mode)?;
                    total_entries += s.parsed_entries;
                    total_channels = s.total_channels;
                }
                Ok((total_entries, total_channels))
            })
            .await;
            let _ = this.update(cx, |app, cx| {
                app.importing = false;
                match res {
                    Ok((entries, total)) => {
                        toast(
                            cx,
                            tf!("Imported {0} entries ({1} channels total)", entries, total),
                        );
                        app.reload_channels(cx);
                    }
                    Err(e) => {
                        toast(cx, tf!("Playlist import failed: {0}", e));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn go(&mut self, route: Route, window: &mut Window, cx: &mut Context<Self>) {
        if route == Route::Settings && self.settings_page.is_none() {
            self.settings_page = Some(cx.new(|cx| SettingsPage::new(window, cx)));
        }
        if route != Route::Tv {
            slot::clear_slot(window, cx);
        }
        self.route = route;
        cx.notify();
    }

    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.url_input.read(cx).focus_handle(cx).is_focused(window)
            || self.search_input.read(cx).focus_handle(cx).is_focused(window)
        {
            return;
        }
        let settings = store::settings_snapshot();
        if ev.keystroke.key.eq_ignore_ascii_case("escape") {
            if window.is_fullscreen() {
                toggle_fullscreen(window, cx);
                cx.stop_propagation();
                return;
            }
            if self.route == Route::Settings {
                self.go(Route::Tv, window, cx);
                cx.stop_propagation();
                return;
            }
        }

        let action = shortcuts::match_in(&settings.shortcuts, shortcuts::ALL, ev);
        let space = !ev.keystroke.modifiers.control
            && !ev.keystroke.modifiers.alt
            && !ev.keystroke.modifiers.platform
            && ev.keystroke.key.eq_ignore_ascii_case("space");

        match action {
            Some(Action::FocusSearch) => {
                let fh = self.search_input.read(cx).focus_handle(cx);
                window.focus(&fh, cx);
            }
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
            Some(Action::Fullscreen) => toggle_fullscreen(window, cx),
            Some(Action::Pip) => pip::open(cx),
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
                toast(cx, format!("{}: {}", t("Aspect ratio"), t(aspect::label(next))));
                cx.refresh_windows();
            }
            Some(Action::PlayPause) if !ev.is_held => {
                player(cx).update(cx, |pl, cx| {
                    if pl.current.is_some() {
                        pl.toggle_pause_with_feedback(cx);
                    }
                });
            }
            None if space && !ev.is_held && self.route == Route::Tv => {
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
                    .gap_1p5()
                    .child(
                        nav_tab(
                            "nav-tv",
                            "tv",
                            t("TV"),
                            self.route == Route::Tv,
                            cx,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.go(Route::Tv, window, cx);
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
                    .gap_1()
                    .child(
                        icon_button("win-pip", "picture-in-picture", cx).on_click(|_, _, cx| {
                            pip::open(cx);
                        }),
                    )
                    .child(
                        icon_button("win-min", "minus", cx).on_click(|_, window, _| {
                            #[cfg(windows)]
                            if crate::tray::hide(window) {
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

        let _ = ui;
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
        let p = pal(cx);
        let ui = *cx.global::<UiState>();
        let url_input = self.url_input.clone();
        let search_input = self.search_input.clone();
        let active_key = player(cx)
            .read(cx)
            .current
            .as_ref()
            .map(|c| c.id.clone());
        let mode = self.import_mode;
        let visible_channels: Vec<ChannelRecord> = self.channels.iter().take(300).cloned().collect();

        let sidebar = div()
            .w(px(320.))
            .flex_none()
            .h_full()
            .bg(p.surface)
            .border_r_1()
            .border_color(p.border)
            .p_3()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.text)
                            .child(t("Channel list").to_string()),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .child(
                                div()
                                    .text_xs()
                                    .px_2()
                                    .py_0p5()
                                    .rounded_full()
                                    .bg(p.chip)
                                    .text_color(p.text2)
                                    .child(format!("{}", self.channels.len())),
                            )
                            .when(!self.sources.is_empty(), |d| {
                                d.child(
                                    div()
                                        .id("clear-all-sources")
                                        .px_2()
                                        .py_0p5()
                                        .rounded_md()
                                        .bg(p.chip)
                                        .hover(move |s| s.bg(p.hover))
                                        .cursor_pointer()
                                        .text_xs()
                                        .text_color(p.text2)
                                        .child(t("Clear").to_string())
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            for src in this.sources.clone() {
                                                let _ = iptv_store::delete_source(src.id);
                                            }
                                            this.reload_channels(cx);
                                        })),
                                )
                            }),
                    ),
            )
            // Import local playlist / direct URL + Merge vs Separate mode toggle
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(Input::new(&url_input))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .child(
                                div()
                                    .id("import-local-file")
                                    .flex_1()
                                    .h_8()
                                    .rounded_lg()
                                    .bg(p.accent)
                                    .text_color(white())
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .gap_1p5()
                                    .cursor_pointer()
                                    .child(icon("folder-open").size_3p5().text_color(white()))
                                    .child(t("Import file").to_string())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.pick_local_playlists(cx);
                                    })),
                            )
                            .child(
                                div()
                                    .id("import-url-btn")
                                    .flex_1()
                                    .h_8()
                                    .rounded_lg()
                                    .bg(p.chip)
                                    .hover(move |s| s.bg(p.hover))
                                    .text_color(p.text)
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .gap_1p5()
                                    .cursor_pointer()
                                    .child(icon("play-fill").size_3p5().text_color(p.text))
                                    .child(t("Load URL").to_string())
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        let url =
                                            this.url_input.read(cx).value().trim().to_string();
                                        if !url.is_empty() {
                                            this.submit_url(url, window, cx);
                                        }
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .child(mode_pill(
                                "mode-merge",
                                t("Merge mirrors"),
                                mode == SourceMode::Merge,
                                cx,
                                cx.listener(|this, _, _, cx| {
                                    this.import_mode = SourceMode::Merge;
                                    cx.notify();
                                }),
                            ))
                            .child(mode_pill(
                                "mode-separate",
                                t("Separate group"),
                                mode == SourceMode::Separate,
                                cx,
                                cx.listener(|this, _, _, cx| {
                                    this.import_mode = SourceMode::Separate;
                                    cx.notify();
                                }),
                            )),
                    ),
            )
            .when(!self.sources.is_empty(), |d| {
                d.child(Input::new(&search_input))
            })
            .child(if self.importing {
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(spinner(cx))
                    .into_any_element()
            } else if visible_channels.is_empty() {
                div()
                    .flex_1()
                    .rounded_xl()
                    .border_1()
                    .border_color(p.border)
                    .p_4()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .child(icon("tv").size_8().text_color(p.text3))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.text)
                            .text_center()
                            .child(t("No playlists loaded yet").to_string()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(p.text2)
                            .text_center()
                            .child(
                                t("Import local .m3u / .m3u8 / .txt files or load a playlist URL to populate channels.")
                                    .to_string(),
                            ),
                    )
                    .into_any_element()
            } else {
                div()
                    .flex_1()
                    .min_h_0()
                    .child(
                        widgets::page_scroll("channels-scroll", &self.channels_scroll)
                            .flex_col()
                            .children(visible_channels.into_iter().map(|ch| {
                                let is_active = active_key.as_deref() == Some(ch.channel_key.as_str());
                                let ch_click = ch.clone();
                                div()
                                    .id(SharedString::from(format!("ch-{}", ch.id)))
                                    .px_2p5()
                                    .py_2()
                                    .rounded_lg()
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap_2()
                                    .when(is_active, |d| d.bg(p.hover))
                                    .when(!is_active, |d| d.hover(move |s| s.bg(p.surface2)))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_2()
                                            .min_w_0()
                                            .child(
                                                div()
                                                    .w(px(28.))
                                                    .flex_none()
                                                    .text_xs()
                                                    .text_color(p.text3)
                                                    .child(format!("{}", ch.number)),
                                            )
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_col()
                                                    .min_w_0()
                                                    .child(
                                                        div()
                                                            .text_sm()
                                                            .font_weight(if is_active {
                                                                FontWeight::SEMIBOLD
                                                            } else {
                                                                FontWeight::NORMAL
                                                            })
                                                            .text_color(p.text)
                                                            .truncate()
                                                            .child(ch.name.clone()),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_xs()
                                                            .text_color(p.text2)
                                                            .truncate()
                                                            .child(ch.group_name.clone()),
                                                    ),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_1()
                                            .flex_none()
                                            .when(ch.stream_count > 1, |d| {
                                                d.child(
                                                    div()
                                                        .px_1p5()
                                                        .py_0p5()
                                                        .rounded_sm()
                                                        .bg(p.chip)
                                                        .text_xs()
                                                        .text_color(p.text2)
                                                        .child(format!("×{}", ch.stream_count)),
                                                )
                                            })
                                            .when(ch.is_drm, |d| {
                                                d.child(
                                                    div()
                                                        .px_1p5()
                                                        .py_0p5()
                                                        .rounded_sm()
                                                        .bg(rgb(0x991b1b))
                                                        .text_xs()
                                                        .text_color(white())
                                                        .child("DRM"),
                                                )
                                            })
                                            .when(ch.is_acestream, |d| {
                                                d.child(
                                                    div()
                                                        .px_1p5()
                                                        .py_0p5()
                                                        .rounded_sm()
                                                        .bg(rgb(0x1e40af))
                                                        .text_xs()
                                                        .text_color(white())
                                                        .child("ACE"),
                                                )
                                            }),
                                    )
                                    .on_click(move |_, _, cx| {
                                        let rec = ch_click.clone();
                                        player(cx).update(cx, |pl, cx| {
                                            pl.play_channel_record(&rec, cx);
                                        });
                                    })
                            })),
                    )
                    .into_any_element()
            });

        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .when(ui.sidebar_open && !ui.fullscreen, |d| d.child(sidebar))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .bg(black())
                    .child(slot::player_slot(cx)),
            )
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
            .when(!ui.fullscreen, |d| d.child(self.render_titlebar(window, cx)))
            .child(match self.route {
                Route::Tv => self.render_tv_body(cx).into_any_element(),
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
        .h_8()
        .px_3()
        .rounded_lg()
        .cursor_pointer()
        .text_sm()
        .font_weight(FontWeight::MEDIUM)
        .when(active, |d| d.bg(p.hover).text_color(p.text))
        .when(!active, |d| {
            d.text_color(p.text2)
                .hover(move |st| st.bg(p.surface2).text_color(p.text))
        })
        .child(icon(icon_name).size_4().text_color(if active { p.accent } else { p.text2 }))
        .child(label.to_string())
}

fn mode_pill(
    id: &'static str,
    label: &str,
    active: bool,
    cx: &App,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let p = pal(cx);
    div()
        .id(id)
        .flex_1()
        .py_1()
        .rounded_md()
        .text_center()
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .when(active, |d| d.bg(p.hover).text_color(p.text))
        .when(!active, |d| {
            d.bg(p.surface2)
                .text_color(p.text2)
                .hover(move |s| s.text_color(p.text))
        })
        .child(label.to_string())
        .on_click(on_click)
}

