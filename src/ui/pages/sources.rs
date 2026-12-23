//! M3U / M3U8 / TXT Playlist Manager: add from URL or local files, toggle enabled/mode,
//! edit name/URL, refresh one or all sources, and delete sources.
use crate::i18n::{t, tf};
use crate::iptv::loader;
use crate::iptv::merge::SourceMode;
use crate::iptv::store::{self as iptv_store, SourceRecord};
use crate::iptv::xtream;
use crate::ui::widgets::*;
use crate::ui::*;
use gpui_kit::component::input::{Input, InputEvent, InputState};

pub struct SourcesPage {
    sources: Vec<SourceRecord>,
    add_name: Entity<InputState>,
    add_url: Entity<InputState>,
    add_mode: SourceMode,
    xtream_server: Entity<InputState>,
    xtream_user: Entity<InputState>,
    xtream_pass: Entity<InputState>,
    xtream_include_vod: bool,
    busy_label: Option<String>,
    editing: Option<EditingSource>,
    scroll: ScrollHandle,
    _subs: Vec<Subscription>,
}

struct EditingSource {
    id: i64,
    name: Entity<InputState>,
    location: Entity<InputState>,
    mode: SourceMode,
}

impl SourcesPage {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let add_name = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t("Display name (optional)"))
        });
        let add_url = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t("Playlist URL (http://, https://…)"))
        });
        let xtream_server = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t("Server URL (http://host:port)"))
        });
        let xtream_user = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t("Username"))
        });
        let xtream_pass = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t("Password"))
        });

        let mut subs = Vec::new();
        subs.push(cx.subscribe_in(
            &add_url,
            window,
            |this: &mut Self, _, ev: &InputEvent, _, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    this.add_remote_url(cx);
                }
            },
        ));
        subs.push(cx.subscribe_in(
            &xtream_pass,
            window,
            |this: &mut Self, _, ev: &InputEvent, _, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    this.connect_xtream(cx);
                }
            },
        ));

        Self {
            sources: iptv_store::list_sources(),
            add_name,
            add_url,
            add_mode: SourceMode::Merge,
            xtream_server,
            xtream_user,
            xtream_pass,
            xtream_include_vod: false,
            busy_label: None,
            editing: None,
            scroll: ScrollHandle::new(),
            _subs: subs,
        }
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.sources = iptv_store::list_sources();
        cx.notify();
    }

    fn add_remote_url(&mut self, cx: &mut Context<Self>) {
        if self.busy_label.is_some() {
            return;
        }
        let url = self.add_url.read(cx).value().trim().to_string();
        if url.is_empty() {
            return;
        }
        let name_val = self.add_name.read(cx).value().trim().to_string();
        let mode = self.add_mode;
        self.busy_label = Some(t("Loading playlist…").to_string());
        cx.notify();

        cx.spawn(async move |this, cx| {
            let res = blocking(move || {
                let opt_name = (!name_val.is_empty()).then_some(name_val.as_str());
                loader::import_remote_url(&url, opt_name, mode)
            })
            .await;
            let _ = this.update(cx, |page, cx| {
                page.busy_label = None;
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
                        page.reload(cx);
                        crate::ui::app::notify_catalog_changed(cx);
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

    fn import_local_files(&mut self, cx: &mut Context<Self>) {
        if self.busy_label.is_some() {
            return;
        }
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(t("Import M3U / M3U8 / TXT playlist").into()),
        });
        let mode = self.add_mode;
        let custom_name = self.add_name.read(cx).value().trim().to_string();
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
            let _ = this.update(cx, |page, cx| {
                page.busy_label = Some(t("Importing local playlists…").to_string());
                cx.notify();
            });
            let res = blocking(move || -> anyhow::Result<(usize, usize)> {
                let single = paths.len() == 1;
                let mut entries = 0usize;
                let mut total = 0usize;
                for p in paths {
                    let name = if single && !custom_name.is_empty() {
                        Some(custom_name.as_str())
                    } else {
                        None
                    };
                    let s = loader::import_local_file(&p, name, mode)?;
                    entries += s.parsed_entries;
                    total = s.total_channels;
                }
                Ok((entries, total))
            })
            .await;
            let _ = this.update(cx, |page, cx| {
                page.busy_label = None;
                match res {
                    Ok((entries, total)) => {
                        toast(
                            cx,
                            tf!("Imported {0} entries ({1} channels total)", entries, total),
                        );
                        page.reload(cx);
                        crate::ui::app::notify_catalog_changed(cx);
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

    fn connect_xtream(&mut self, cx: &mut Context<Self>) {
        if self.busy_label.is_some() {
            return;
        }
        let server = self.xtream_server.read(cx).value().trim().to_string();
        let user = self.xtream_user.read(cx).value().trim().to_string();
        let pass = self.xtream_pass.read(cx).value().trim().to_string();
        if server.is_empty() || user.is_empty() || pass.is_empty() {
            toast(cx, t("Enter Xtream Server URL, Username, and Password"));
            return;
        }
        let include_vod = self.xtream_include_vod;
        let mode = self.add_mode;
        self.busy_label = Some(t("Connecting to Xtream Codes…").to_string());
        cx.notify();

        cx.spawn(async move |this, cx| {
            let res = blocking(move || {
                xtream::import_xtream_account(&server, &user, &pass, None, include_vod, mode)
            })
            .await;
            let _ = this.update(cx, |page, cx| {
                page.busy_label = None;
                match res {
                    Ok(sum) => {
                        let epg_note = if sum.epg_registered { " + EPG" } else { "" };
                        toast(
                            cx,
                            tf!(
                                "Xtream {0}: {1} live, {2} VOD ({3} channels total{4})",
                                sum.source_name,
                                sum.live_count,
                                sum.vod_count,
                                sum.total_channels,
                                epg_note
                            ),
                        );
                        page.reload(cx);
                        crate::ui::app::notify_catalog_changed(cx);
                    }
                    Err(e) => {
                        toast(cx, tf!("Xtream login failed: {0}", e));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn refresh_one(&mut self, source: SourceRecord, cx: &mut Context<Self>) {
        if self.busy_label.is_some() {
            return;
        }
        self.busy_label = Some(tf!("Refreshing {0}…", source.name));
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = blocking(move || loader::refresh_source(&source)).await;
            let _ = this.update(cx, |page, cx| {
                page.busy_label = None;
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
                    }
                    Err(e) => {
                        toast(cx, tf!("Refresh failed: {0}", e));
                    }
                }
                page.reload(cx);
                crate::ui::app::notify_catalog_changed(cx);
            });
        })
        .detach();
    }

    pub fn refresh_all(&mut self, cx: &mut Context<Self>) {
        if self.busy_label.is_some() {
            return;
        }
        let sources: Vec<SourceRecord> = iptv_store::list_sources()
            .into_iter()
            .filter(|s| s.enabled)
            .collect();
        if sources.is_empty() {
            return;
        }
        self.busy_label = Some(tf!("Refreshing {0} sources…", sources.len()));
        cx.notify();
        cx.spawn(async move |this, cx| {
            let (ok_count, err_count) = blocking(move || {
                let mut ok = 0usize;
                let mut err = 0usize;
                for s in sources {
                    if loader::refresh_source(&s).is_ok() {
                        ok += 1;
                    } else {
                        err += 1;
                    }
                }
                (ok, err)
            })
            .await;
            let _ = this.update(cx, |page, cx| {
                page.busy_label = None;
                toast(
                    cx,
                    tf!("Refreshed {0} sources ({1} failed)", ok_count, err_count),
                );
                page.reload(cx);
                crate::ui::app::notify_catalog_changed(cx);
            });
        })
        .detach();
    }

    fn start_edit(&mut self, src: &SourceRecord, window: &mut Window, cx: &mut Context<Self>) {
        let name = cx.new(|cx| {
            let mut i = InputState::new(window, cx).placeholder(t("Display name"));
            i.set_value(src.name.clone(), window, cx);
            i
        });
        let location = cx.new(|cx| {
            let mut i = InputState::new(window, cx).placeholder(t("URL or file path"));
            i.set_value(src.location.clone(), window, cx);
            i
        });
        self.editing = Some(EditingSource {
            id: src.id,
            name,
            location,
            mode: src.mode,
        });
        cx.notify();
    }

    fn save_edit(&mut self, cx: &mut Context<Self>) {
        let Some(edit) = self.editing.take() else {
            return;
        };
        let name = edit.name.read(cx).value().trim().to_string();
        let loc = edit.location.read(cx).value().trim().to_string();
        if !name.is_empty() && !loc.is_empty() {
            let _ = iptv_store::update_source_meta(edit.id, &name, &loc, edit.mode);
            toast(cx, t("Saved"));
            self.reload(cx);
            crate::ui::app::notify_catalog_changed(cx);
        } else {
            cx.notify();
        }
    }
}

fn format_timestamp(unix_secs: i64) -> String {
    if unix_secs <= 0 {
        return "—".into();
    }
    chrono::DateTime::from_timestamp(unix_secs, 0)
        .map(|dt| {
            dt.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_else(|| "—".into())
}

impl Render for SourcesPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = pal(cx);
        let add_mode = self.add_mode;
        let busy = self.busy_label.clone();

        let add_card = div()
            .p_4()
            .rounded_xl()
            .bg(p.surface)
            .border_1()
            .border_color(p.border)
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
                            .child(t("Add playlist source").to_string()),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .child(mode_chip(
                                "add-mode-merge",
                                t("Merge mirrors"),
                                add_mode == SourceMode::Merge,
                                cx,
                                cx.listener(|this, _, _, cx| {
                                    this.add_mode = SourceMode::Merge;
                                    cx.notify();
                                }),
                            ))
                            .child(mode_chip(
                                "add-mode-sep",
                                t("Separate group"),
                                add_mode == SourceMode::Separate,
                                cx,
                                cx.listener(|this, _, _, cx| {
                                    this.add_mode = SourceMode::Separate;
                                    cx.notify();
                                }),
                            )),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(div().w(px(220.)).child(Input::new(&self.add_name)))
                    .child(div().flex_1().child(Input::new(&self.add_url))),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .id("mgr-add-url")
                            .h_8()
                            .px_4()
                            .rounded_lg()
                            .bg(p.accent)
                            .text_color(white())
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .cursor_pointer()
                            .child(icon("plus").size_3p5().text_color(white()))
                            .child(t("Add URL").to_string())
                            .on_click(cx.listener(|this, _, _, cx| this.add_remote_url(cx))),
                    )
                    .child(
                        pill("mgr-import-files", Some("folder-open"), "Import file", cx)
                            .on_click(cx.listener(|this, _, _, cx| this.import_local_files(cx))),
                    )
                    .child(
                        pill("mgr-play-direct", Some("play-fill"), "Play", cx).on_click(
                            cx.listener(|this, _, window, cx| {
                                let url = this.add_url.read(cx).value().trim().to_string();
                                if url.is_empty() {
                                    return;
                                }
                                let title = {
                                    let n = this.add_name.read(cx).value().trim().to_string();
                                    (!n.is_empty()).then_some(n)
                                };
                                crate::player::controller::player(cx)
                                    .update(cx, |pl, cx| pl.play_url(url, title, cx));
                                crate::ui::app::go_to(crate::ui::app::Route::Tv, window, cx);
                            }),
                        ),
                    )
                    .when(!self.sources.is_empty(), |d| {
                        d.child(
                            pill("mgr-refresh-all", Some("refresh-cw"), "Refresh all", cx)
                                .on_click(cx.listener(|this, _, _, cx| this.refresh_all(cx))),
                        )
                    })
                    .when_some(busy, |d, msg| {
                        d.child(
                            div()
                                .ml_2()
                                .flex()
                                .items_center()
                                .gap_2()
                                .text_xs()
                                .text_color(p.text2)
                                .child(msg),
                        )
                    }),
            );

        let hide_dead = crate::store::settings_snapshot().hide_dead_channels;
        let failed_count = self
            .sources
            .iter()
            .filter(|s| s.last_error.is_some())
            .count();

        let list_cards = self
            .sources
            .iter()
            .filter(|s| !hide_dead || s.last_error.is_none())
            .map(|src| {
            let is_editing = self.editing.as_ref().is_some_and(|e| e.id == src.id);
            if is_editing && let Some(edit) = &self.editing {
                let edit_mode = edit.mode;
                return div()
                    .p_4()
                    .rounded_xl()
                    .bg(p.surface)
                    .border_1()
                    .border_color(p.accent)
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(div().w(px(200.)).child(Input::new(&edit.name)))
                            .child(div().flex_1().child(Input::new(&edit.location))),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .gap_1p5()
                                    .child(mode_chip(
                                        "edit-mode-merge",
                                        t("Merge mirrors"),
                                        edit_mode == SourceMode::Merge,
                                        cx,
                                        cx.listener(|this, _, _, cx| {
                                            if let Some(e) = &mut this.editing {
                                                e.mode = SourceMode::Merge;
                                            }
                                            cx.notify();
                                        }),
                                    ))
                                    .child(mode_chip(
                                        "edit-mode-sep",
                                        t("Separate group"),
                                        edit_mode == SourceMode::Separate,
                                        cx,
                                        cx.listener(|this, _, _, cx| {
                                            if let Some(e) = &mut this.editing {
                                                e.mode = SourceMode::Separate;
                                            }
                                            cx.notify();
                                        }),
                                    )),
                            )
                            .child(
                                div()
                                    .flex()
                                    .gap_2()
                                    .child(
                                        div()
                                            .id("edit-save")
                                            .px_3()
                                            .py_1()
                                            .rounded_md()
                                            .bg(p.accent)
                                            .text_color(white())
                                            .text_xs()
                                            .font_weight(FontWeight::MEDIUM)
                                            .cursor_pointer()
                                            .child(t("Save").to_string())
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.save_edit(cx);
                                            })),
                                    )
                                    .child(
                                        div()
                                            .id("edit-cancel")
                                            .px_3()
                                            .py_1()
                                            .rounded_md()
                                            .bg(p.chip)
                                            .text_color(p.text)
                                            .text_xs()
                                            .cursor_pointer()
                                            .child(t("Cancel").to_string())
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.editing = None;
                                                cx.notify();
                                            })),
                                    ),
                            ),
                    )
                    .into_any_element();
            }

            let id = src.id;
            let enabled = src.enabled;
            let mode = src.mode;
            let src_for_refresh = src.clone();
            let src_for_edit = src.clone();

            div()
                .p_4()
                .rounded_xl()
                .bg(p.surface)
                .border_1()
                .border_color(p.border)
                .flex()
                .items_center()
                .justify_between()
                .gap_4()
                .when(!enabled, |d| d.opacity(0.6))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .min_w_0()
                        .flex_1()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(p.text)
                                        .child(src.name.clone()),
                                )
                                .child(
                                    div()
                                        .px_1p5()
                                        .py_0p5()
                                        .rounded_sm()
                                        .bg(p.chip)
                                        .text_xs()
                                        .text_color(p.text2)
                                        .child(if src.is_local {
                                            t("Local file").to_string()
                                        } else {
                                            "URL".to_string()
                                        }),
                                )
                                .child(
                                    div()
                                        .id(SharedString::from(format!("src-mode-{id}")))
                                        .px_1p5()
                                        .py_0p5()
                                        .rounded_sm()
                                        .bg(p.chip)
                                        .hover(move |s| s.bg(p.hover))
                                        .cursor_pointer()
                                        .text_xs()
                                        .text_color(p.accent)
                                        .child(match mode {
                                            SourceMode::Merge => t("Merge mirrors").to_string(),
                                            SourceMode::Separate => t("Separate group").to_string(),
                                        })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            let next = match mode {
                                                SourceMode::Merge => SourceMode::Separate,
                                                SourceMode::Separate => SourceMode::Merge,
                                            };
                                            let _ = iptv_store::set_source_mode(id, next);
                                            this.reload(cx);
                                            crate::ui::app::notify_catalog_changed(cx);
                                        })),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(p.text2)
                                        .child(tf!("{0} entries", src.channel_count)),
                                ),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(p.text3)
                                .truncate()
                                .child(format!(
                                    "{} · {}",
                                    src.location,
                                    format_timestamp(src.updated_at)
                                )),
                        )
                        .when_some(src.last_error.clone(), |d, err| {
                            d.child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(0xf87171))
                                    .truncate()
                                    .child(err),
                            )
                        }),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .flex_none()
                        .child(
                            div()
                                .id(SharedString::from(format!("src-en-{id}")))
                                .px_2p5()
                                .py_1()
                                .rounded_md()
                                .cursor_pointer()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .when(enabled, |d| d.bg(rgb(0x166534)).text_color(white()))
                                .when(!enabled, |d| d.bg(p.chip).text_color(p.text2))
                                .child(
                                    t(if enabled { "Enabled" } else { "Disabled" }).to_string(),
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let _ = iptv_store::set_source_enabled(id, !enabled);
                                    this.reload(cx);
                                    crate::ui::app::notify_catalog_changed(cx);
                                })),
                        )
                        .child(
                            icon_button(SharedString::from(format!("src-ref-{id}")), "refresh-cw", cx)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.refresh_one(src_for_refresh.clone(), cx);
                                })),
                        )
                        .child(
                            icon_button(SharedString::from(format!("src-edit-{id}")), "pencil", cx)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.start_edit(&src_for_edit, window, cx);
                                })),
                        )
                        .child(
                            icon_button(SharedString::from(format!("src-del-{id}")), "trash-2", cx)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let _ = iptv_store::delete_source(id);
                                    this.reload(cx);
                                    crate::ui::app::notify_catalog_changed(cx);
                                })),
                        ),
                )
                .into_any_element()
        });

        let xtream_vod = self.xtream_include_vod;
        let xtream_card = div()
            .p_4()
            .rounded_xl()
            .bg(p.surface)
            .border_1()
            .border_color(p.border)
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
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.text)
                                    .child(t("Xtream Codes API").to_string()),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(p.text2)
                                    .child(
                                        t("Sign in with Server URL, Username, and Password to import Live TV, optional VOD, and XMLTV EPG.")
                                            .to_string(),
                                    ),
                            ),
                    )
                    .child(mode_chip(
                        "xtream-toggle-vod",
                        t("Include VOD"),
                        xtream_vod,
                        cx,
                        cx.listener(|this, _, _, cx| {
                            this.xtream_include_vod = !this.xtream_include_vod;
                            cx.notify();
                        }),
                    )),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(div().flex_1().child(Input::new(&self.xtream_server)))
                    .child(div().w(px(160.)).child(Input::new(&self.xtream_user)))
                    .child(div().w(px(160.)).child(Input::new(&self.xtream_pass))),
            )
            .child(
                div().flex().items_center().gap_2().child(
                    div()
                        .id("mgr-xtream-connect")
                        .h_8()
                        .px_4()
                        .rounded_lg()
                        .bg(p.accent)
                        .text_color(white())
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .cursor_pointer()
                        .child(icon("plus").size_3p5().text_color(white()))
                        .child(t("Connect Xtream").to_string())
                        .on_click(cx.listener(|this, _, _, cx| this.connect_xtream(cx))),
                ),
            );

        div()
            .size_full()
            .bg(p.bg)
            .child(
                page_scroll("sources-scroll", &self.scroll)
                    .flex_col()
                    .child(
                        div()
                            .w_full()
                            .max_w(px(900.))
                            .p_6()
                            .flex()
                            .flex_col()
                            .gap_5()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap_3()
                                    .child(section_title(t("Playlist Manager").to_string(), cx))
                                    .when(failed_count > 0 || hide_dead, |d| {
                                        d.child(mode_chip(
                                            "mgr-hide-dead-sources",
                                            &if hide_dead && failed_count > 0 {
                                                tf!(
                                                    "Hide dead channels & sources ({0})",
                                                    failed_count
                                                )
                                            } else {
                                                t("Hide dead channels & sources").to_string()
                                            },
                                            hide_dead,
                                            cx,
                                            cx.listener(|_, _, _, cx| {
                                                crate::store::update_settings(|s| {
                                                    s.hide_dead_channels = !s.hide_dead_channels;
                                                });
                                                crate::ui::app::notify_catalog_changed(cx);
                                            }),
                                        ))
                                    }),
                            )
                            .child(add_card)
                            .child(xtream_card)
                            .children(list_cards),
                    ),
            )
    }
}

fn mode_chip(
    id: &'static str,
    label: &str,
    active: bool,
    cx: &App,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let p = pal(cx);
    div()
        .id(id)
        .px_2p5()
        .py_1()
        .rounded_md()
        .cursor_pointer()
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .when(active, |d| d.bg(p.accent).text_color(white()))
        .when(!active, |d| {
            d.bg(p.chip)
                .text_color(p.text2)
                .hover(move |s| s.bg(p.hover).text_color(p.text))
        })
        .child(label.to_string())
        .on_click(on_click)
}

