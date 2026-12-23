//! Phase 4: XMLTV EPG Guide, Stream Health Checker, Hidden Groups, Multiple Favorite Lists,
//! manual channel ordering, and local custom channel name/number editor.
use crate::i18n::{t, tf};
use crate::iptv::epg::{self, EpgProgramme, EpgSourceRecord};
use crate::iptv::health::{self, HealthScanHandle, HealthScanSummary, HealthStatus};
use crate::iptv::store::{self as iptv_store, ChannelQuery, ChannelRecord, FavoriteListRecord};
use crate::store;
use crate::ui::widgets::*;
use crate::ui::*;
use chrono::{Local, TimeZone, Utc};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use std::collections::HashMap;
use std::time::Duration;

#[derive(Clone, Copy, PartialEq, Eq)]
enum EpgTab {
    Guide,
    Health,
    Organize,
}

pub struct EpgPage {
    tab: EpgTab,
    // EPG Guide state
    epg_sources: Vec<EpgSourceRecord>,
    show_sources_drawer: bool,
    epg_name_input: Entity<InputState>,
    epg_url_input: Entity<InputState>,
    prog_search_input: Entity<InputState>,
    epg_busy: Option<String>,
    channels: Vec<ChannelRecord>,
    epg_now_map: HashMap<String, EpgProgramme>,
    selected_channel_key: Option<String>,
    selected_schedule: Vec<EpgProgramme>,
    search_results: Vec<EpgProgramme>,
    // Health & Groups state
    all_groups: Vec<(String, usize, bool)>,
    scan_group: Option<String>,
    scan_handle: Option<HealthScanHandle>,
    scan_summary: Option<HealthScanSummary>,
    // Organize (Custom Lists + Channel Rename/Renumber) state
    fav_lists: Vec<FavoriteListRecord>,
    selected_fav_list: Option<i64>, // None = default Favorites
    selected_list_channels: Vec<ChannelRecord>,
    new_list_input: Entity<InputState>,
    edit_search_input: Entity<InputState>,
    edit_candidates: Vec<ChannelRecord>,
    editing_channel: Option<ChannelRecord>,
    edit_name_input: Entity<InputState>,
    edit_num_input: Entity<InputState>,
    editing_membership: Vec<i64>,
    // Scroll handles
    scroll_main: ScrollHandle,
    scroll_channels: ScrollHandle,
    scroll_schedule: ScrollHandle,
    _subs: Vec<Subscription>,
}

impl EpgPage {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let epg_name_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t("EPG name (optional)"))
        });
        let epg_url_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t("XMLTV URL (.xml or .xml.gz)"))
        });
        let prog_search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t("Search programmes…"))
        });
        let new_list_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t("New list name (e.g. Sports, News)…"))
        });
        let edit_search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t("Search channel to customize…"))
        });
        let edit_name_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t("Custom channel name"))
        });
        let edit_num_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t("Channel #"))
        });

        let mut subs = Vec::new();
        subs.push(cx.subscribe_in(
            &epg_url_input,
            window,
            |this: &mut Self, _, ev: &InputEvent, _, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    this.add_epg_url(cx);
                }
            },
        ));
        subs.push(cx.subscribe_in(
            &prog_search_input,
            window,
            |this: &mut Self, _, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    this.update_prog_search(cx);
                }
            },
        ));
        subs.push(cx.subscribe_in(
            &new_list_input,
            window,
            |this: &mut Self, _, ev: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    this.create_list(window, cx);
                }
            },
        ));
        subs.push(cx.subscribe_in(
            &edit_search_input,
            window,
            |this: &mut Self, _, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    this.refresh_edit_candidates(cx);
                }
            },
        ));

        let mut page = Self {
            tab: EpgTab::Guide,
            epg_sources: Vec::new(),
            show_sources_drawer: false,
            epg_name_input,
            epg_url_input,
            prog_search_input,
            epg_busy: None,
            channels: Vec::new(),
            epg_now_map: HashMap::new(),
            selected_channel_key: None,
            selected_schedule: Vec::new(),
            search_results: Vec::new(),
            all_groups: Vec::new(),
            scan_group: None,
            scan_handle: None,
            scan_summary: None,
            fav_lists: Vec::new(),
            selected_fav_list: None,
            selected_list_channels: Vec::new(),
            new_list_input,
            edit_search_input,
            edit_candidates: Vec::new(),
            editing_channel: None,
            edit_name_input,
            edit_num_input,
            editing_membership: Vec::new(),
            scroll_main: ScrollHandle::new(),
            scroll_channels: ScrollHandle::new(),
            scroll_schedule: ScrollHandle::new(),
            _subs: subs,
        };
        epg::sync_epg_urls_from_playlists();
        page.reload(cx);
        if page.epg_sources.is_empty() {
            page.show_sources_drawer = true;
        }
        page
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        let offset = store::settings_snapshot().epg_offset_hours;
        self.epg_sources = epg::list_epg_sources();
        self.channels = iptv_store::query_channels(&ChannelQuery {
            include_hidden_groups: false,
            ..Default::default()
        });
        self.epg_now_map = epg::current_programmes_map(offset);
        self.all_groups = iptv_store::list_all_groups_with_visibility();
        self.fav_lists = iptv_store::list_favorite_lists();
        if let Some(lid) = self.selected_fav_list
            && !self.fav_lists.iter().any(|l| l.id == lid)
        {
            self.selected_fav_list = None;
        }
        self.refresh_selected_list_channels();
        self.refresh_edit_candidates(cx);

        // Preserve or pick first channel with EPG (or first channel overall)
        if self
            .selected_channel_key
            .as_deref()
            .is_none_or(|k| !self.channels.iter().any(|c| c.channel_key == k))
        {
            self.selected_channel_key = self
                .channels
                .iter()
                .find(|c| {
                    epg::lookup_in_map(&self.epg_now_map, c.tvg_id.as_deref(), &c.name).is_some()
                })
                .or_else(|| self.channels.first())
                .map(|c| c.channel_key.clone());
        }
        self.reload_selected_schedule();
        self.update_prog_search(cx);

        if let Some(ec) = &self.editing_channel {
            let key = ec.channel_key.clone();
            self.editing_channel = iptv_store::find_channel_by_key(&key);
            self.editing_membership = iptv_store::favorite_list_membership(&key);
        }
        cx.notify();
    }

    fn reload_selected_schedule(&mut self) {
        let offset = store::settings_snapshot().epg_offset_hours;
        if let Some(key) = &self.selected_channel_key
            && let Some(ch) = self.channels.iter().find(|c| &c.channel_key == key)
        {
            self.selected_schedule =
                epg::schedule_for_channel(ch.tvg_id.as_deref(), &ch.name, offset);
        } else {
            self.selected_schedule.clear();
        }
    }

    fn update_prog_search(&mut self, cx: &mut Context<Self>) {
        let q = self.prog_search_input.read(cx).value().trim().to_string();
        if q.is_empty() {
            self.search_results.clear();
        } else {
            let offset = store::settings_snapshot().epg_offset_hours;
            self.search_results = epg::search_programmes(&q, offset);
        }
        cx.notify();
    }

    fn refresh_selected_list_channels(&mut self) {
        self.selected_list_channels = if let Some(lid) = self.selected_fav_list {
            iptv_store::query_channels(&ChannelQuery {
                favorite_list_id: Some(lid),
                include_hidden_groups: true,
                ..Default::default()
            })
        } else {
            iptv_store::query_channels(&ChannelQuery {
                favorites_only: true,
                include_hidden_groups: true,
                ..Default::default()
            })
        };
    }

    fn refresh_edit_candidates(&mut self, cx: &mut Context<Self>) {
        let q = self.edit_search_input.read(cx).value().trim().to_string();
        let mut list = iptv_store::query_channels(&ChannelQuery {
            search: &q,
            include_hidden_groups: true,
            ..Default::default()
        });
        list.truncate(40);
        self.edit_candidates = list;
        cx.notify();
    }

    fn select_channel_for_edit(
        &mut self,
        ch: ChannelRecord,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name_val = ch.custom_name.clone().unwrap_or_else(|| ch.name.clone());
        let num_val = ch.custom_number.unwrap_or(ch.number).to_string();
        self.edit_name_input
            .update(cx, |i, cx| i.set_value(name_val, window, cx));
        self.edit_num_input
            .update(cx, |i, cx| i.set_value(num_val, window, cx));
        self.editing_membership = iptv_store::favorite_list_membership(&ch.channel_key);
        self.editing_channel = Some(ch);
        cx.notify();
    }

    fn add_epg_url(&mut self, cx: &mut Context<Self>) {
        if self.epg_busy.is_some() {
            return;
        }
        let url = self.epg_url_input.read(cx).value().trim().to_string();
        if url.is_empty() {
            return;
        }
        let name = self.epg_name_input.read(cx).value().trim().to_string();
        self.epg_busy = Some(t("Loading EPG…").to_string());
        cx.notify();

        cx.spawn(async move |this, cx| {
            let res = blocking(move || {
                let opt = (!name.is_empty()).then_some(name.as_str());
                epg::import_epg_source(&url, opt, false, 0)
            })
            .await;
            let _ = this.update(cx, |page, cx| {
                page.epg_busy = None;
                match res {
                    Ok(sum) => {
                        toast(
                            cx,
                            tf!(
                                "Loaded EPG {0} ({1} channels, {2} programmes)",
                                sum.source_name,
                                sum.channel_count,
                                sum.programme_count
                            ),
                        );
                        page.reload(cx);
                        crate::ui::app::notify_catalog_changed(cx);
                    }
                    Err(e) => {
                        toast(cx, tf!("EPG load failed: {0}", e));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn import_epg_file(&mut self, cx: &mut Context<Self>) {
        if self.epg_busy.is_some() {
            return;
        }
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(t("Import XMLTV EPG (.xml / .xml.gz)").into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |page, cx| {
                page.epg_busy = Some(t("Loading EPG…").to_string());
                cx.notify();
            });
            let path_str = path.to_string_lossy().into_owned();
            let res = blocking(move || epg::import_epg_source(&path_str, None, true, 0)).await;
            let _ = this.update(cx, |page, cx| {
                page.epg_busy = None;
                match res {
                    Ok(sum) => {
                        toast(
                            cx,
                            tf!(
                                "Loaded EPG {0} ({1} channels, {2} programmes)",
                                sum.source_name,
                                sum.channel_count,
                                sum.programme_count
                            ),
                        );
                        page.reload(cx);
                        crate::ui::app::notify_catalog_changed(cx);
                    }
                    Err(e) => {
                        toast(cx, tf!("EPG load failed: {0}", e));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn refresh_epg_one(&mut self, src: EpgSourceRecord, cx: &mut Context<Self>) {
        if self.epg_busy.is_some() {
            return;
        }
        self.epg_busy = Some(tf!("Refreshing {0}…", src.name));
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = blocking(move || epg::refresh_epg_source(&src)).await;
            let _ = this.update(cx, |page, cx| {
                page.epg_busy = None;
                match res {
                    Ok(sum) => {
                        toast(
                            cx,
                            tf!(
                                "Loaded EPG {0} ({1} channels, {2} programmes)",
                                sum.source_name,
                                sum.channel_count,
                                sum.programme_count
                            ),
                        );
                        page.reload(cx);
                        crate::ui::app::notify_catalog_changed(cx);
                    }
                    Err(e) => {
                        toast(cx, tf!("EPG load failed: {0}", e));
                        page.reload(cx);
                    }
                }
            });
        })
        .detach();
    }

    fn refresh_all_epg(&mut self, cx: &mut Context<Self>) {
        if self.epg_busy.is_some() {
            return;
        }
        epg::sync_epg_urls_from_playlists();
        let sources: Vec<EpgSourceRecord> = epg::list_epg_sources()
            .into_iter()
            .filter(|s| s.enabled)
            .collect();
        if sources.is_empty() {
            toast(cx, t("No EPG sources configured yet"));
            self.show_sources_drawer = true;
            cx.notify();
            return;
        }
        let n = sources.len();
        self.epg_busy = Some(tf!("Refreshing {0} sources…", n));
        cx.notify();
        cx.spawn(async move |this, cx| {
            let (ok, failed, progs) = blocking(move || {
                let mut ok = 0usize;
                let mut failed = 0usize;
                let mut progs = 0usize;
                for s in sources {
                    match epg::refresh_epg_source(&s) {
                        Ok(sum) => {
                            ok += 1;
                            progs += sum.programme_count;
                        }
                        Err(_) => failed += 1,
                    }
                }
                (ok, failed, progs)
            })
            .await;
            let _ = this.update(cx, |page, cx| {
                page.epg_busy = None;
                toast(
                    cx,
                    tf!("EPG refreshed: {0} ok, {1} failed ({2} programmes)", ok, failed, progs),
                );
                page.reload(cx);
                crate::ui::app::notify_catalog_changed(cx);
            });
        })
        .detach();
    }

    fn start_health_scan(&mut self, cx: &mut Context<Self>) {
        if self.scan_handle.is_some() {
            return;
        }
        let target_channels = iptv_store::query_channels(&ChannelQuery {
            group: self.scan_group.as_deref(),
            include_hidden_groups: true,
            ..Default::default()
        });
        if target_channels.is_empty() {
            toast(cx, t("No matching channels"));
            return;
        }
        let handle = HealthScanHandle::new(target_channels.len());
        self.scan_handle = Some(handle.clone());
        self.scan_summary = None;
        cx.notify();

        let (tx, mut rx) = futures::channel::oneshot::channel();
        let h_worker = handle.clone();
        std::thread::spawn(move || {
            let summary = health::run_health_scan(target_channels, h_worker);
            let _ = tx.send(summary);
        });

        cx.spawn(async move |this, cx| loop {
            if let Ok(Some(summary)) = rx.try_recv() {
                let _ = this.update(cx, |page, cx| {
                    page.scan_handle = None;
                    page.scan_summary = Some(summary);
                    page.reload(cx);
                    crate::ui::app::notify_catalog_changed(cx);
                    toast(
                        cx,
                        tf!(
                            "Health check finished: {0} OK, {1} slow, {2} dead",
                            summary.ok,
                            summary.slow,
                            summary.dead
                        ),
                    );
                });
                break;
            }
            let _ = this.update(cx, |_, cx| cx.notify());
            cx.background_executor()
                .timer(Duration::from_millis(250))
                .await;
        })
        .detach();
    }

    fn stop_health_scan(&mut self, cx: &mut Context<Self>) {
        if let Some(h) = &self.scan_handle {
            h.cancel();
            cx.notify();
        }
    }

    fn create_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.new_list_input.read(cx).value().trim().to_string();
        if name.is_empty() {
            return;
        }
        match iptv_store::create_favorite_list(&name) {
            Ok(id) => {
                self.new_list_input
                    .update(cx, |i, cx| i.set_value("", window, cx));
                self.selected_fav_list = Some(id);
                self.reload(cx);
                crate::ui::app::notify_catalog_changed(cx);
                toast(cx, t("Saved"));
            }
            Err(e) => toast(cx, format!("{e}")),
        }
    }

    fn render_epg_sources_drawer(&self, cx: &mut Context<Self>) -> Div {
        let p = pal(cx);
        let busy = self.epg_busy.is_some();

        let mut box_d = div()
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
                            .child(t("EPG Sources (XMLTV)").to_string()),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(action_btn(
                                "epg-sync-m3u",
                                "refresh-cw",
                                t("Sync from playlists"),
                                false,
                                cx,
                                cx.listener(|this, _, _, cx| {
                                    let added = epg::sync_epg_urls_from_playlists();
                                    this.reload(cx);
                                    if added > 0 {
                                        toast(cx, tf!("Found {0} new EPG URLs from playlists", added));
                                    } else {
                                        toast(cx, t("All playlist EPG URLs are already synced"));
                                    }
                                }),
                            ))
                            .child(action_btn(
                                "epg-import-file",
                                "plus",
                                t("Import file"),
                                false,
                                cx,
                                cx.listener(|this, _, _, cx| {
                                    this.import_epg_file(cx);
                                }),
                            )),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().w(px(200.)).child(Input::new(&self.epg_name_input)))
                    .child(div().flex_1().child(Input::new(&self.epg_url_input)))
                    .child(action_btn(
                        "epg-add-url",
                        "plus",
                        t("Add URL"),
                        true,
                        cx,
                        cx.listener(move |this, _, _, cx| {
                            if !busy {
                                this.add_epg_url(cx);
                            }
                        }),
                    )),
            );

        if self.epg_sources.is_empty() {
            box_d = box_d.child(
                div()
                    .text_xs()
                    .text_color(p.text2)
                    .child(
                        t("Add an XMLTV (.xml / .xml.gz) URL or import a local file. Playlists with url-tvg headers are detected automatically.")
                            .to_string(),
                    ),
            );
        } else {
            box_d = box_d.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .children(self.epg_sources.iter().map(|src| {
                        let s_ref = src.clone();
                        let s_id = src.id;
                        let off = src.offset_hours;
                        div()
                            .px_3()
                            .py_2()
                            .rounded_lg()
                            .bg(p.surface2)
                            .border_1()
                            .border_color(p.border)
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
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
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(p.text)
                                                    .child(src.name.clone()),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .px_1p5()
                                                    .py_0p5()
                                                    .rounded_sm()
                                                    .bg(p.chip)
                                                    .text_color(p.text2)
                                                    .child(tf!("{0} programmes", src.programme_count)),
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
                                            .text_xs()
                                            .text_color(p.text3)
                                            .truncate()
                                            .child(src.location.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .flex_none()
                                    .child(mini_btn(
                                        SharedString::from(format!("epg-off-dec-{s_id}")),
                                        "-1h",
                                        cx,
                                        cx.listener(move |this, _, _, cx| {
                                            let _ = epg::set_epg_source_offset(s_id, off - 1);
                                            this.reload(cx);
                                            crate::ui::app::notify_catalog_changed(cx);
                                        }),
                                    ))
                                    .child(
                                        div()
                                            .w(px(36.))
                                            .text_center()
                                            .text_xs()
                                            .text_color(p.text2)
                                            .child(format_offset(off)),
                                    )
                                    .child(mini_btn(
                                        SharedString::from(format!("epg-off-inc-{s_id}")),
                                        "+1h",
                                        cx,
                                        cx.listener(move |this, _, _, cx| {
                                            let _ = epg::set_epg_source_offset(s_id, off + 1);
                                            this.reload(cx);
                                            crate::ui::app::notify_catalog_changed(cx);
                                        }),
                                    ))
                                    .child(
                                        icon_button(
                                            SharedString::from(format!("epg-ref-{s_id}")),
                                            "refresh-cw",
                                            cx,
                                        )
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.refresh_epg_one(s_ref.clone(), cx);
                                        })),
                                    )
                                    .child(
                                        icon_button(
                                            SharedString::from(format!("epg-del-{s_id}")),
                                            "trash-2",
                                            cx,
                                        )
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            let _ = epg::delete_epg_source(s_id);
                                            this.reload(cx);
                                            crate::ui::app::notify_catalog_changed(cx);
                                        })),
                                    ),
                            )
                    })),
            );
        }

        box_d
    }

    fn render_guide_tab(&self, cx: &mut Context<Self>) -> Div {
        let p = pal(cx);
        let now_ts = Utc::now().timestamp();
        let global_offset = store::settings_snapshot().epg_offset_hours;
        let query_active = !self.prog_search_input.read(cx).value().trim().is_empty();

        let selected_channel = self
            .selected_channel_key
            .as_deref()
            .and_then(|k| self.channels.iter().find(|c| c.channel_key == k))
            .cloned();

        let mut root = div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_3()
            // Top controls row
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        div()
                            .w(px(340.))
                            .child(Input::new(&self.prog_search_input)),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .px_2()
                                    .py_1()
                                    .rounded_lg()
                                    .bg(p.surface)
                                    .border_1()
                                    .border_color(p.border)
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(p.text2)
                                            .mr_1()
                                            .child(t("EPG offset").to_string()),
                                    )
                                    .child(mini_btn(
                                        "epg-goff-dec",
                                        "-",
                                        cx,
                                        cx.listener(|this, _, _, cx| {
                                            store::update_settings(|s| {
                                                s.epg_offset_hours =
                                                    (s.epg_offset_hours - 1).clamp(-12, 12);
                                            });
                                            this.reload(cx);
                                            crate::ui::app::notify_catalog_changed(cx);
                                        }),
                                    ))
                                    .child(
                                        div()
                                            .w(px(36.))
                                            .text_center()
                                            .text_xs()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(p.text)
                                            .child(format_offset(global_offset)),
                                    )
                                    .child(mini_btn(
                                        "epg-goff-inc",
                                        "+",
                                        cx,
                                        cx.listener(|this, _, _, cx| {
                                            store::update_settings(|s| {
                                                s.epg_offset_hours =
                                                    (s.epg_offset_hours + 1).clamp(-12, 12);
                                            });
                                            this.reload(cx);
                                            crate::ui::app::notify_catalog_changed(cx);
                                        }),
                                    )),
                            )
                            .child(action_btn(
                                "epg-toggle-sources",
                                "list",
                                tf!("EPG Sources ({0})", self.epg_sources.len()),
                                self.show_sources_drawer,
                                cx,
                                cx.listener(|this, _, _, cx| {
                                    this.show_sources_drawer = !this.show_sources_drawer;
                                    cx.notify();
                                }),
                            ))
                            .child(action_btn(
                                "epg-refresh-all",
                                "refresh-cw",
                                t("Refresh EPG"),
                                true,
                                cx,
                                cx.listener(|this, _, _, cx| {
                                    this.refresh_all_epg(cx);
                                }),
                            )),
                    ),
            )
            .when_some(self.epg_busy.clone(), |d, msg| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .py_2()
                        .rounded_lg()
                        .bg(p.surface2)
                        .text_xs()
                        .text_color(p.text)
                        .child(spinner(cx))
                        .child(msg),
                )
            })
            .when(self.show_sources_drawer, |d| {
                d.child(self.render_epg_sources_drawer(cx))
            });

        if query_active {
            // Cross-channel EPG programme search results
            root = root.child(
                div()
                    .flex_1()
                    .min_h_0()
                    .rounded_xl()
                    .bg(p.surface)
                    .border_1()
                    .border_color(p.border)
                    .overflow_hidden()
                    .child(
                        page_scroll("epg-search-scroll", &self.scroll_schedule)
                            .flex_col()
                            .child(
                                div()
                                    .p_4()
                                    .flex()
                                    .flex_col()
                                    .gap_2()
                                    .when(self.search_results.is_empty(), |d| {
                                        d.child(
                                            div()
                                                .py_8()
                                                .text_center()
                                                .text_sm()
                                                .text_color(p.text2)
                                                .child(t("No matching programmes found").to_string()),
                                        )
                                    })
                                    .children(self.search_results.iter().enumerate().map(
                                        |(i, prog)| {
                                            let matched_ch = self.channels.iter().find(|c| {
                                                c.tvg_id.as_deref().is_some_and(|id| {
                                                    id.eq_ignore_ascii_case(&prog.channel_id)
                                                }) || c.name.eq_ignore_ascii_case(&prog.channel_id)
                                            });
                                            render_programme_card(
                                                SharedString::from(format!("epg-sr-{i}")),
                                                prog,
                                                now_ts,
                                                matched_ch.cloned(),
                                                true,
                                                cx,
                                            )
                                        },
                                    )),
                            ),
                    ),
            );
        } else {
            // Two-pane channel list + day schedule timeline
            let left_pane = div()
                .w(px(280.))
                .flex_none()
                .h_full()
                .rounded_xl()
                .bg(p.surface)
                .border_1()
                .border_color(p.border)
                .overflow_hidden()
                .child(
                    page_scroll("epg-ch-scroll", &self.scroll_channels)
                        .flex_col()
                        .child(
                            div()
                                .p_2()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .when(self.channels.is_empty(), |d| {
                                    d.child(
                                        div()
                                            .p_4()
                                            .text_xs()
                                            .text_color(p.text2)
                                            .text_center()
                                            .child(t("No playlists loaded yet").to_string()),
                                    )
                                })
                                .children(self.channels.iter().take(250).map(|ch| {
                                    let is_sel = self.selected_channel_key.as_deref()
                                        == Some(ch.channel_key.as_str());
                                    let now_prog = epg::lookup_in_map(
                                        &self.epg_now_map,
                                        ch.tvg_id.as_deref(),
                                        &ch.name,
                                    );
                                    let key = ch.channel_key.clone();
                                    div()
                                        .id(SharedString::from(format!("epg-ch-{}", ch.id)))
                                        .px_2p5()
                                        .py_2()
                                        .rounded_lg()
                                        .cursor_pointer()
                                        .flex()
                                        .flex_col()
                                        .gap_0p5()
                                        .when(is_sel, |d| d.bg(p.hover))
                                        .when(!is_sel, |d| d.hover(move |s| s.bg(p.surface2)))
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .justify_between()
                                                .gap_2()
                                                .child(
                                                    div()
                                                        .text_sm()
                                                        .font_weight(if is_sel {
                                                            FontWeight::SEMIBOLD
                                                        } else {
                                                            FontWeight::NORMAL
                                                        })
                                                        .text_color(p.text)
                                                        .truncate()
                                                        .child(format!("{} · {}", ch.number, ch.name)),
                                                )
                                                .when(now_prog.is_some(), |d| {
                                                    d.child(
                                                        div()
                                                            .size_2()
                                                            .flex_none()
                                                            .rounded_full()
                                                            .bg(p.accent),
                                                    )
                                                }),
                                        )
                                        .when_some(now_prog, |d, pr| {
                                            d.child(
                                                div()
                                                    .text_xs()
                                                    .text_color(p.text2)
                                                    .truncate()
                                                    .child(pr.title.clone()),
                                            )
                                        })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.selected_channel_key = Some(key.clone());
                                            this.reload_selected_schedule();
                                            cx.notify();
                                        }))
                                })),
                        ),
                );

            let right_pane = div()
                .flex_1()
                .min_w_0()
                .h_full()
                .rounded_xl()
                .bg(p.surface)
                .border_1()
                .border_color(p.border)
                .overflow_hidden()
                .flex()
                .flex_col()
                .when_some(selected_channel, |d, ch| {
                    let ch_play = ch.clone();
                    d.child(
                        div()
                            .px_4()
                            .py_3()
                            .border_b_1()
                            .border_color(p.border)
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .text_base()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(p.text)
                                            .child(format!("#{} {}", ch.number, ch.name)),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(p.text2)
                                            .child(format!(
                                                "{}{}",
                                                ch.group_name,
                                                ch.tvg_id
                                                    .as_deref()
                                                    .map(|id| format!(" · tvg-id: {id}"))
                                                    .unwrap_or_default()
                                            )),
                                    ),
                            )
                            .child(action_btn(
                                "epg-watch-ch",
                                "play-fill",
                                t("Watch channel"),
                                true,
                                cx,
                                move |_, window, cx| {
                                    crate::ui::app::play_channel_with_history(ch_play.clone(), cx);
                                    crate::ui::app::go_to(crate::ui::app::Route::Tv, window, cx);
                                },
                            )),
                    )
                })
                .child(
                    div().flex_1().min_h_0().w_full().child(
                        page_scroll("epg-sched-scroll", &self.scroll_schedule)
                            .flex_col()
                            .child(
                                div()
                                    .p_4()
                                    .flex()
                                    .flex_col()
                                    .gap_2()
                                    .when(self.selected_schedule.is_empty(), |d| {
                                        d.child(
                                            div()
                                                .py_10()
                                                .flex()
                                                .flex_col()
                                                .items_center()
                                                .gap_2()
                                                .child(
                                                    icon("calendar")
                                                        .size_8()
                                                        .text_color(p.text3),
                                                )
                                                .child(
                                                    div()
                                                        .text_sm()
                                                        .text_color(p.text2)
                                                        .child(
                                                            t("No EPG schedule available for this channel")
                                                                .to_string(),
                                                        ),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(p.text3)
                                                        .child(
                                                            t("Refresh EPG or add an XMLTV source that matches this channel's tvg-id or name.")
                                                                .to_string(),
                                                        ),
                                                ),
                                        )
                                    })
                                    .children(self.selected_schedule.iter().enumerate().map(
                                        |(i, prog)| {
                                            render_programme_card(
                                                SharedString::from(format!("epg-slot-{i}")),
                                                prog,
                                                now_ts,
                                                None,
                                                false,
                                                cx,
                                            )
                                        },
                                    )),
                            ),
                    ),
                );

            root = root.child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .gap_3()
                    .child(left_pane)
                    .child(right_pane),
            );
        }

        root
    }

    fn render_health_tab(&self, cx: &mut Context<Self>) -> Div {
        let p = pal(cx);
        let hide_dead = store::settings_snapshot().hide_dead_channels;
        let scanning = self.scan_handle.is_some();

        // Aggregate current health stats across all channels
        let all_ch = iptv_store::query_channels(&ChannelQuery {
            include_hidden_groups: true,
            ..Default::default()
        });
        let mut ok_n = 0usize;
        let mut slow_n = 0usize;
        let mut dead_n = 0usize;
        let mut unchecked_n = 0usize;
        for c in &all_ch {
            match c.health_status {
                Some(HealthStatus::Ok) => ok_n += 1,
                Some(HealthStatus::Slow) => slow_n += 1,
                Some(HealthStatus::Dead) => dead_n += 1,
                None => unchecked_n += 1,
            }
        }

        let health_card = div()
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
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_base()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.text)
                                    .child(t("Stream Health Check").to_string()),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(p.text2)
                                    .child(
                                        t("Checks channel streams in parallel and marks Green (OK), Yellow (Slow), or Red (Dead).")
                                            .to_string(),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .when(!scanning, |d| {
                                d.child(action_btn(
                                    "health-start",
                                    "activity",
                                    t("Start scan"),
                                    true,
                                    cx,
                                    cx.listener(|this, _, _, cx| this.start_health_scan(cx)),
                                ))
                            })
                            .when(scanning, |d| {
                                d.child(action_btn(
                                    "health-stop",
                                    "square",
                                    t("Stop"),
                                    true,
                                    cx,
                                    cx.listener(|this, _, _, cx| this.stop_health_scan(cx)),
                                ))
                            })
                            .child(action_btn(
                                "health-clear",
                                "trash-2",
                                t("Clear"),
                                false,
                                cx,
                                cx.listener(|this, _, _, cx| {
                                    let _ = iptv_store::clear_health_statuses();
                                    this.scan_summary = None;
                                    this.reload(cx);
                                    crate::ui::app::notify_catalog_changed(cx);
                                }),
                            )),
                    ),
            )
            // Target group selector chips
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_1p5()
                    .child(
                        div()
                            .text_xs()
                            .text_color(p.text2)
                            .mr_1()
                            .child(t("Scan scope:").to_string()),
                    )
                    .child(pill_chip(
                        "scan-grp-all",
                        t("All channels").to_string(),
                        self.scan_group.is_none(),
                        cx,
                        cx.listener(|this, _, _, cx| {
                            this.scan_group = None;
                            cx.notify();
                        }),
                    ))
                    .children(self.all_groups.iter().enumerate().map(|(i, (g, n, _))| {
                        let active = self.scan_group.as_deref() == Some(g.as_str());
                        let g_name = g.clone();
                        pill_chip(
                            SharedString::from(format!("scan-grp-{i}")),
                            format!("{g} ({n})"),
                            active,
                            cx,
                            cx.listener(move |this, _, _, cx| {
                                this.scan_group = Some(g_name.clone());
                                cx.notify();
                            }),
                        )
                    })),
            )
            // Progress bar while scanning
            .when_some(self.scan_handle.clone(), |d, h| {
                let (done, total) = h.progress();
                let pct = if total > 0 {
                    (done as f32 / total as f32).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .text_xs()
                                .text_color(p.text)
                                .child(tf!("Checking {0}/{1} channels…", done, total))
                                .child(format!("{:.0}%", pct * 100.0)),
                        )
                        .child(
                            div()
                                .h(px(6.))
                                .w_full()
                                .rounded_full()
                                .bg(p.chip)
                                .overflow_hidden()
                                .child(div().h_full().w(relative(pct)).bg(p.accent)),
                        ),
                )
            })
            // Summary badges + Hide dead channels toggle
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(stat_dot_badge(rgb(0x22c55e), tf!("OK: {0}", ok_n), cx))
                            .child(stat_dot_badge(rgb(0xeab308), tf!("Slow: {0}", slow_n), cx))
                            .child(stat_dot_badge(rgb(0xef4444), tf!("Dead: {0}", dead_n), cx))
                            .child(stat_dot_badge(
                                p.text3,
                                tf!("Unchecked: {0}", unchecked_n),
                                cx,
                            )),
                    )
                    .child(
                        div()
                            .id("toggle-hide-dead")
                            .px_3()
                            .py_1p5()
                            .rounded_lg()
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .when(hide_dead, |d| d.bg(p.accent).text_color(white()))
                            .when(!hide_dead, |d| {
                                d.bg(p.chip)
                                    .text_color(p.text)
                                    .hover(move |s| s.bg(p.hover))
                            })
                            .child(icon(if hide_dead { "eye-off" } else { "eye" }).size_3p5())
                            .child(t("Hide dead channels").to_string())
                            .on_click(cx.listener(|this, _, _, cx| {
                                store::update_settings(|s| {
                                    s.hide_dead_channels = !s.hide_dead_channels;
                                });
                                this.reload(cx);
                                crate::ui::app::notify_catalog_changed(cx);
                            })),
                    ),
            )
            .when_some(self.scan_summary, |d, sum| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(p.text2)
                        .child(if sum.cancelled {
                            tf!(
                                "Last scan cancelled after {0} channels ({1} OK, {2} slow, {3} dead).",
                                sum.checked,
                                sum.ok,
                                sum.slow,
                                sum.dead
                            )
                        } else {
                            tf!(
                                "Last scan completed: {0} channels checked ({1} OK, {2} slow, {3} dead).",
                                sum.checked,
                                sum.ok,
                                sum.slow,
                                sum.dead
                            )
                        }),
                )
            });

        // Hidden Groups manager card
        let groups_card = div()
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
                    .flex_col()
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.text)
                            .child(t("Channel Groups Visibility").to_string()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(p.text2)
                            .child(
                                t("Hide unwanted groups from the TV channel sidebar without deleting their playlist.")
                                    .to_string(),
                            ),
                    ),
            )
            .when(self.all_groups.is_empty(), |d| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(p.text3)
                        .child(t("No playlists loaded yet").to_string()),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .children(self.all_groups.iter().enumerate().map(|(i, (g, cnt, hidden))| {
                        let g_name = g.clone();
                        let next_hidden = !*hidden;
                        div()
                            .id(SharedString::from(format!("grp-vis-{i}")))
                            .px_3()
                            .py_1p5()
                            .rounded_lg()
                            .cursor_pointer()
                            .border_1()
                            .border_color(p.border)
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_xs()
                            .when(*hidden, |d| {
                                d.bg(p.bg)
                                    .text_color(p.text3)
                                    .hover(move |s| s.bg(p.surface2))
                            })
                            .when(!*hidden, |d| {
                                d.bg(p.surface2)
                                    .text_color(p.text)
                                    .hover(move |s| s.bg(p.hover))
                            })
                            .child(
                                icon(if *hidden { "eye-off" } else { "eye" })
                                    .size_3p5()
                                    .text_color(if *hidden { p.text3 } else { p.accent }),
                            )
                            .child(format!("{g} ({cnt})"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let _ = iptv_store::set_group_hidden(&g_name, next_hidden);
                                this.reload(cx);
                                crate::ui::app::notify_catalog_changed(cx);
                            }))
                    })),
            );

        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(
                page_scroll("epg-health-scroll", &self.scroll_main)
                    .flex_col()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_4()
                            .pb_6()
                            .child(health_card)
                            .child(groups_card),
                    ),
            )
    }

    fn render_organize_tab(&self, cx: &mut Context<Self>) -> Div {
        let p = pal(cx);
        let sel_list_id = self.selected_fav_list;

        // Left: Multiple Favorite Lists & Manual Reorder
        let lists_panel = div()
            .flex_1()
            .min_w_0()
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
                    .flex_col()
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.text)
                            .child(t("Favorite Lists & Order").to_string()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(p.text2)
                            .child(
                                t("Create custom lists (e.g. News, Sports, Movies) and reorder channels with Up / Down.")
                                    .to_string(),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().child(Input::new(&self.new_list_input)))
                    .child(action_btn(
                        "create-fav-list",
                        "plus",
                        t("Create list"),
                        true,
                        cx,
                        cx.listener(|this, _, window, cx| this.create_list(window, cx)),
                    )),
            )
            // Selectable list chips
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_1p5()
                    .child(pill_chip(
                        "fl-default",
                        t("Favorites").to_string(),
                        sel_list_id.is_none(),
                        cx,
                        cx.listener(|this, _, _, cx| {
                            this.selected_fav_list = None;
                            this.refresh_selected_list_channels();
                            cx.notify();
                        }),
                    ))
                    .children(self.fav_lists.iter().map(|fl| {
                        let lid = fl.id;
                        let active = sel_list_id == Some(lid);
                        div()
                            .flex()
                            .items_center()
                            .gap_0p5()
                            .child(pill_chip(
                                SharedString::from(format!("fl-{lid}")),
                                format!("{} ({})", fl.name, fl.item_count),
                                active,
                                cx,
                                cx.listener(move |this, _, _, cx| {
                                    this.selected_fav_list = Some(lid);
                                    this.refresh_selected_list_channels();
                                    cx.notify();
                                }),
                            ))
                            .child(
                                div()
                                    .id(SharedString::from(format!("fl-del-{lid}")))
                                    .size_6()
                                    .rounded_full()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(p.hover))
                                    .child(icon("x").size_3().text_color(p.text3))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let _ = iptv_store::delete_favorite_list(lid);
                                        this.reload(cx);
                                        crate::ui::app::notify_catalog_changed(cx);
                                    })),
                            )
                    })),
            )
            // Channels inside the selected list with Up / Down manual ordering
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .when(self.selected_list_channels.is_empty(), |d| {
                        d.child(
                            div()
                                .py_6()
                                .text_center()
                                .text_xs()
                                .text_color(p.text3)
                                .child(
                                    t("No channels in this list yet. Select a channel on the right to add it.")
                                        .to_string(),
                                ),
                        )
                    })
                    .children(self.selected_list_channels.iter().enumerate().map(|(i, ch)| {
                        let total = self.selected_list_channels.len();
                        let key_up = ch.channel_key.clone();
                        let key_dn = ch.channel_key.clone();
                        let key_rm = ch.channel_key.clone();
                        let ch_play = ch.clone();
                        div()
                            .px_3()
                            .py_2()
                            .rounded_lg()
                            .bg(p.surface2)
                            .border_1()
                            .border_color(p.border)
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(p.text3)
                                            .w(px(26.))
                                            .child(format!("#{}", ch.number)),
                                    )
                                    .child(
                                        div()
                                            .text_sm()
                                            .text_color(p.text)
                                            .truncate()
                                            .child(ch.name.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .flex_none()
                                    .when(i > 0, |d| {
                                        d.child(
                                            icon_button(
                                                SharedString::from(format!("ord-up-{i}")),
                                                "arrow-up",
                                                cx,
                                            )
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                let _ = iptv_store::move_favorite_item(
                                                    sel_list_id,
                                                    &key_up,
                                                    -1,
                                                );
                                                this.refresh_selected_list_channels();
                                                crate::ui::app::notify_catalog_changed(cx);
                                                cx.notify();
                                            })),
                                        )
                                    })
                                    .when(i + 1 < total, |d| {
                                        d.child(
                                            icon_button(
                                                SharedString::from(format!("ord-dn-{i}")),
                                                "arrow-down",
                                                cx,
                                            )
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                let _ = iptv_store::move_favorite_item(
                                                    sel_list_id,
                                                    &key_dn,
                                                    1,
                                                );
                                                this.refresh_selected_list_channels();
                                                crate::ui::app::notify_catalog_changed(cx);
                                                cx.notify();
                                            })),
                                        )
                                    })
                                    .child(
                                        icon_button(
                                            SharedString::from(format!("ord-play-{i}")),
                                            "play-fill",
                                            cx,
                                        )
                                        .on_click(move |_, window, cx| {
                                            crate::ui::app::play_channel_with_history(
                                                ch_play.clone(),
                                                cx,
                                            );
                                            crate::ui::app::go_to(
                                                crate::ui::app::Route::Tv,
                                                window,
                                                cx,
                                            );
                                        }),
                                    )
                                    .child(
                                        icon_button(
                                            SharedString::from(format!("ord-rm-{i}")),
                                            "trash-2",
                                            cx,
                                        )
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if let Some(lid) = sel_list_id {
                                                let _ = iptv_store::toggle_channel_in_list(
                                                    lid, &key_rm,
                                                );
                                            } else {
                                                let _ = iptv_store::toggle_favorite(&key_rm);
                                            }
                                            this.reload(cx);
                                            crate::ui::app::notify_catalog_changed(cx);
                                        })),
                                    ),
                            )
                    })),
            );

        // Right: Channel Custom Name / Number & List Membership Editor
        let editor_panel = div()
            .flex_1()
            .min_w_0()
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
                    .flex_col()
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.text)
                            .child(t("Customize Channel").to_string()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(p.text2)
                            .child(
                                t("Rename or renumber any channel locally (preserved across playlist refreshes) and assign it to custom lists.")
                                    .to_string(),
                            ),
                    ),
            )
            .child(Input::new(&self.edit_search_input))
            // Selected channel edit form
            .when_some(self.editing_channel.clone(), |d, ch| {
                let key_save = ch.channel_key.clone();
                let key_reset = ch.channel_key.clone();
                let key_mem = ch.channel_key.clone();
                d.child(
                    div()
                        .p_3()
                        .rounded_lg()
                        .bg(p.surface2)
                        .border_1()
                        .border_color(p.accent)
                        .flex()
                        .flex_col()
                        .gap_2p5()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.text)
                                .child(format!("{} ({})", ch.name, ch.group_name)),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(div().w(px(96.)).child(Input::new(&self.edit_num_input)))
                                .child(div().flex_1().child(Input::new(&self.edit_name_input))),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(action_btn(
                                    "ch-edit-save",
                                    "check",
                                    t("Save"),
                                    true,
                                    cx,
                                    cx.listener(move |this, _, _, cx| {
                                        let name =
                                            this.edit_name_input.read(cx).value().trim().to_string();
                                        let num = this
                                            .edit_num_input
                                            .read(cx)
                                            .value()
                                            .trim()
                                            .parse::<u32>()
                                            .ok();
                                        let _ = iptv_store::set_channel_override(
                                            &key_save,
                                            (!name.is_empty()).then_some(name.as_str()),
                                            num,
                                        );
                                        this.reload(cx);
                                        crate::ui::app::notify_catalog_changed(cx);
                                        toast(cx, t("Saved"));
                                    }),
                                ))
                                .child(action_btn(
                                    "ch-edit-reset",
                                    "rotate-cw",
                                    t("Reset"),
                                    false,
                                    cx,
                                    cx.listener(move |this, _, window, cx| {
                                        let _ = iptv_store::set_channel_override(
                                            &key_reset, None, None,
                                        );
                                        this.reload(cx);
                                        if let Some(fresh) =
                                            iptv_store::find_channel_by_key(&key_reset)
                                        {
                                            this.select_channel_for_edit(fresh, window, cx);
                                        }
                                        crate::ui::app::notify_catalog_changed(cx);
                                        toast(cx, t("Reset"));
                                    }),
                                )),
                        )
                        .when(!self.fav_lists.is_empty(), |box_m| {
                            box_m.child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_1p5()
                                    .pt_1()
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(p.text2)
                                            .mr_1()
                                            .child(t("Lists:").to_string()),
                                    )
                                    .children(self.fav_lists.iter().map(|fl| {
                                        let lid = fl.id;
                                        let in_list = self.editing_membership.contains(&lid);
                                        let k = key_mem.clone();
                                        pill_chip(
                                            SharedString::from(format!("mem-{lid}")),
                                            if in_list {
                                                format!("✓ {}", fl.name)
                                            } else {
                                                format!("+ {}", fl.name)
                                            },
                                            in_list,
                                            cx,
                                            cx.listener(move |this, _, _, cx| {
                                                let _ = iptv_store::toggle_channel_in_list(lid, &k);
                                                this.reload(cx);
                                                crate::ui::app::notify_catalog_changed(cx);
                                            }),
                                        )
                                    })),
                            )
                        }),
                )
            })
            // Candidate channel list
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(self.edit_candidates.iter().map(|ch| {
                        let is_sel = self
                            .editing_channel
                            .as_ref()
                            .is_some_and(|e| e.channel_key == ch.channel_key);
                        let ch_clone = ch.clone();
                        div()
                            .id(SharedString::from(format!("ed-cand-{}", ch.id)))
                            .px_2p5()
                            .py_1p5()
                            .rounded_md()
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .when(is_sel, |d| d.bg(p.hover))
                            .when(!is_sel, |d| d.hover(move |s| s.bg(p.surface2)))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(p.text3)
                                            .w(px(32.))
                                            .child(format!("#{}", ch.number)),
                                    )
                                    .child(
                                        div()
                                            .text_sm()
                                            .text_color(p.text)
                                            .truncate()
                                            .child(ch.name.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(p.text3)
                                    .truncate()
                                    .child(ch.group_name.clone()),
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.select_channel_for_edit(ch_clone.clone(), window, cx);
                            }))
                    })),
            );

        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(
                page_scroll("epg-org-scroll", &self.scroll_main)
                    .flex_col()
                    .child(
                        div()
                            .flex()
                            .gap_4()
                            .pb_6()
                            .items_start()
                            .child(lists_panel)
                            .child(editor_panel),
                    ),
            )
    }
}

impl Render for EpgPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = pal(cx);
        let tabs = [
            (EpgTab::Guide, "calendar", "EPG Guide"),
            (EpgTab::Health, "activity", "Health & Groups"),
            (EpgTab::Organize, "star", "Lists & Channels"),
        ];

        div()
            .size_full()
            .bg(p.bg)
            .p_5()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_4()
                    .child(section_title(t("EPG & Channel Manager"), cx))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .children(tabs.into_iter().map(|(tab, ico, lbl)| {
                                let active = self.tab == tab;
                                div()
                                    .id(SharedString::from(format!("epg-tab-{lbl}")))
                                    .px_3()
                                    .py_1p5()
                                    .rounded_lg()
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .when(active, |d| d.bg(p.accent).text_color(white()))
                                    .when(!active, |d| {
                                        d.bg(p.surface)
                                            .text_color(p.text2)
                                            .border_1()
                                            .border_color(p.border)
                                            .hover(move |s| s.bg(p.hover).text_color(p.text))
                                    })
                                    .child(icon(ico).size_4())
                                    .child(t(lbl).to_string())
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.tab = tab;
                                        cx.notify();
                                    }))
                            })),
                    ),
            )
            .child(match self.tab {
                EpgTab::Guide => self.render_guide_tab(cx),
                EpgTab::Health => self.render_health_tab(cx),
                EpgTab::Organize => self.render_organize_tab(cx),
            })
    }
}

fn render_programme_card(
    id: SharedString,
    prog: &EpgProgramme,
    now_ts: i64,
    watch_channel: Option<ChannelRecord>,
    show_channel_tag: bool,
    cx: &App,
) -> Stateful<Div> {
    let p = pal(cx);
    let live = prog.is_live_at(now_ts);
    let progress = prog.progress_at(now_ts);
    let time_range = format!(
        "{} – {}",
        format_hm(prog.start_ts),
        format_hm(prog.stop_ts)
    );
    let day_label = format_day(prog.start_ts);

    div()
        .id(id)
        .p_3()
        .rounded_lg()
        .bg(if live { p.hover } else { p.surface2 })
        .border_1()
        .border_color(if live { p.accent } else { p.border })
        .flex()
        .flex_col()
        .gap_1p5()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .min_w_0()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(if live { p.accent } else { p.text2 })
                                .child(format!("{day_label} {time_range}")),
                        )
                        .when(live, |d| {
                            d.child(
                                div()
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded_sm()
                                    .bg(rgb(0xef4444))
                                    .text_xs()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(white())
                                    .child(t("LIVE").to_string()),
                            )
                        })
                        .when(show_channel_tag, |d| {
                            let label = watch_channel
                                .as_ref()
                                .map(|c| c.name.clone())
                                .unwrap_or_else(|| prog.channel_id.clone());
                            d.child(
                                div()
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded_sm()
                                    .bg(p.chip)
                                    .text_xs()
                                    .text_color(p.text2)
                                    .child(label),
                            )
                        })
                        .when_some(prog.category.clone(), |d, cat| {
                            d.child(
                                div()
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded_sm()
                                    .bg(p.chip)
                                    .text_xs()
                                    .text_color(p.text3)
                                    .child(cat),
                            )
                        }),
                )
                .when_some(watch_channel, |d, ch| {
                    d.child(action_btn(
                        SharedString::from(format!("epg-play-sr-{}", ch.id)),
                        "play-fill",
                        t("Watch"),
                        false,
                        cx,
                        move |_, window, cx| {
                            crate::ui::app::play_channel_with_history(ch.clone(), cx);
                            crate::ui::app::go_to(crate::ui::app::Route::Tv, window, cx);
                        },
                    ))
                }),
        )
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.text)
                .child(prog.title.clone()),
        )
        .when_some(prog.description.clone(), |d, desc| {
            d.child(
                div()
                    .text_xs()
                    .text_color(p.text2)
                    .child(desc),
            )
        })
        .when(live, |d| {
            d.child(
                div()
                    .h(px(3.))
                    .w_full()
                    .rounded_full()
                    .bg(p.chip)
                    .overflow_hidden()
                    .child(div().h_full().w(relative(progress)).bg(p.accent)),
            )
        })
}

pub fn format_hm(ts: i64) -> String {
    Local
        .timestamp_opt(ts, 0)
        .single()
        .map(|dt| dt.format("%H:%M").to_string())
        .unwrap_or_else(|| "--:--".into())
}

fn format_day(ts: i64) -> String {
    Local
        .timestamp_opt(ts, 0)
        .single()
        .map(|dt| dt.format("%d/%m").to_string())
        .unwrap_or_default()
}

fn format_offset(h: i32) -> String {
    if h >= 0 {
        format!("+{h}h")
    } else {
        format!("{h}h")
    }
}

fn action_btn(
    id: impl Into<ElementId>,
    ico: &'static str,
    label: impl Into<SharedString>,
    primary: bool,
    cx: &App,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let p = pal(cx);
    div()
        .id(id.into())
        .px_3()
        .py_1p5()
        .rounded_lg()
        .cursor_pointer()
        .flex()
        .items_center()
        .gap_1p5()
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .when(primary, |d| d.bg(p.accent).text_color(white()))
        .when(!primary, |d| {
            d.bg(p.chip)
                .text_color(p.text)
                .hover(move |s| s.bg(p.hover))
        })
        .child(icon(ico).size_3p5())
        .child(label.into())
        .on_click(on_click)
}

fn mini_btn(
    id: impl Into<ElementId>,
    label: &'static str,
    cx: &App,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let p = pal(cx);
    div()
        .id(id.into())
        .px_2()
        .py_0p5()
        .rounded_md()
        .cursor_pointer()
        .bg(p.chip)
        .hover(move |s| s.bg(p.hover))
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(p.text)
        .child(label)
        .on_click(on_click)
}

fn pill_chip(
    id: impl Into<ElementId>,
    label: String,
    active: bool,
    cx: &App,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let p = pal(cx);
    div()
        .id(id.into())
        .px_2p5()
        .py_1()
        .rounded_md()
        .cursor_pointer()
        .text_xs()
        .when(active, |d| {
            d.bg(p.chip_active_bg)
                .text_color(p.chip_active_fg)
                .font_weight(FontWeight::MEDIUM)
        })
        .when(!active, |d| {
            d.bg(p.chip)
                .text_color(p.text2)
                .hover(move |s| s.bg(p.hover).text_color(p.text))
        })
        .child(label)
        .on_click(on_click)
}

fn stat_dot_badge(dot_color: impl Into<Hsla>, label: String, cx: &App) -> Div {
    let p = pal(cx);
    div()
        .px_2p5()
        .py_1()
        .rounded_md()
        .bg(p.chip)
        .flex()
        .items_center()
        .gap_1p5()
        .text_xs()
        .text_color(p.text)
        .child(div().size_2().rounded_full().bg(dot_color.into()))
        .child(label)
}

