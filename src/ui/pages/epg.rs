//! Phase 4: XMLTV EPG Guide, Stream Health Checker, Hidden Groups, Multiple Favorite Lists,
//! manual channel ordering, and local custom channel name/number editor.
use crate::i18n::{t, tf};
use crate::iptv::catchup;
use crate::iptv::epg::{self, DiscoveredEpg, EpgProgramme, EpgSourceRecord};
use crate::iptv::health::{self, HealthScanHandle, HealthScanSummary, HealthStatus};
use crate::iptv::merge::fold_vietnamese;
use crate::iptv::record::{self, ScheduleStatus, ScheduledRecording};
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
    Recordings,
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
    dir_filter_input: Entity<InputState>,
    discovered_from: Option<String>,
    discovered_epgs: Vec<DiscoveredEpg>,
    prog_search_input: Entity<InputState>,
    epg_busy: Option<String>,
    channels: Vec<ChannelRecord>,
    epg_now_map: HashMap<String, EpgProgramme>,
    catchup_live_urls: HashMap<i64, String>,
    health_stats: (usize, usize, usize, usize, usize),
    selected_channel_key: Option<String>,
    selected_schedule: Vec<EpgProgramme>,
    search_results: Vec<EpgProgramme>,
    // Scheduled recordings state
    scheduled_recs: Vec<ScheduledRecording>,
    // Health & Groups state
    all_groups: Vec<(String, usize, bool)>,
    selected_group_mgr: Option<String>,
    selected_group_channels: Vec<ChannelRecord>,
    group_add_search_input: Entity<InputState>,
    group_add_candidates: Vec<ChannelRecord>,
    new_group_input: Entity<InputState>,
    editing_group: Option<String>,
    edit_group_input: Entity<InputState>,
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
    // Scroll handles / virtualized list states
    scroll_main: ScrollHandle,
    schedule_list_state: ListState,
    search_list_state: ListState,
    _subs: Vec<Subscription>,
}

impl EpgPage {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let epg_name_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t("EPG name (optional)"))
        });
        let epg_url_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t("XMLTV URL (.xml / .xml.gz) or directory page"))
        });
        let dir_filter_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t("Filter discovered EPGs (e.g. vietnam, vn, sports)…"))
        });
        let prog_search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t("Search programmes…"))
        });
        let group_add_search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t("Search channels to add to this group…"))
        });
        let new_group_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t("New group name (e.g. Sports, Movies)…"))
        });
        let edit_group_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t("Group name"))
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
            &dir_filter_input,
            window,
            |_, _, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    cx.notify();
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
            &group_add_search_input,
            window,
            |this: &mut Self, _, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    this.refresh_group_add_candidates(cx);
                }
            },
        ));
        subs.push(cx.subscribe_in(
            &new_group_input,
            window,
            |this: &mut Self, _, ev: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    this.create_group(window, cx);
                }
            },
        ));
        subs.push(cx.subscribe_in(
            &edit_group_input,
            window,
            |this: &mut Self, _, ev: &InputEvent, _, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    this.save_group_rename(cx);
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
            dir_filter_input,
            discovered_from: None,
            discovered_epgs: Vec::new(),
            prog_search_input,
            epg_busy: None,
            channels: Vec::new(),
            epg_now_map: HashMap::new(),
            catchup_live_urls: HashMap::new(),
            health_stats: (0, 0, 0, 0, 0),
            selected_channel_key: None,
            selected_schedule: Vec::new(),
            search_results: Vec::new(),
            scheduled_recs: Vec::new(),
            all_groups: Vec::new(),
            selected_group_mgr: None,
            selected_group_channels: Vec::new(),
            group_add_search_input,
            group_add_candidates: Vec::new(),
            new_group_input,
            editing_group: None,
            edit_group_input,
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
            schedule_list_state: ListState::new(0, ListAlignment::Top, px(240.)),
            search_list_state: ListState::new(0, ListAlignment::Top, px(240.)),
            _subs: subs,
        };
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
        self.catchup_live_urls.clear();
        for ch in &self.channels {
            if ch.catchup.is_some() {
                let streams = iptv_store::playable_channel_streams(ch.id);
                let idx =
                    iptv_store::preferred_stream_index(&streams, ch.last_stream_key.as_deref());
                if let Some(st) = streams.get(idx) {
                    self.catchup_live_urls.insert(ch.id, st.url.clone());
                }
            }
        }
        self.refresh_health_stats();
        self.epg_now_map = epg::current_programmes_map(offset);
        self.all_groups = iptv_store::list_all_groups_with_visibility();
        if self
            .selected_group_mgr
            .as_deref()
            .is_none_or(|g| !self.all_groups.iter().any(|(name, _, _)| name == g))
        {
            self.selected_group_mgr = self.all_groups.first().map(|(name, _, _)| name.clone());
        }
        self.refresh_selected_group_channels(cx);
        self.fav_lists = iptv_store::list_favorite_lists();
        self.scheduled_recs = record::list_scheduled_recordings();
        if let Some(lid) = self.selected_fav_list
            && !self.fav_lists.iter().any(|l| l.id == lid)
        {
            self.selected_fav_list = None;
        }
        self.refresh_selected_list_channels();
        self.refresh_edit_candidates(cx);

        // Preserve selection, or default to the currently playing channel, then first channel with EPG
        if self
            .selected_channel_key
            .as_deref()
            .is_none_or(|k| !self.channels.iter().any(|c| c.channel_key == k))
        {
            let playing_key = crate::player::controller::player(cx)
                .read(cx)
                .active_channel
                .as_ref()
                .map(|c| c.channel_key.clone());
            self.selected_channel_key = playing_key
                .filter(|pk| self.channels.iter().any(|c| &c.channel_key == pk))
                .or_else(|| {
                    self.channels
                        .iter()
                        .find(|c| {
                            epg::lookup_in_map(&self.epg_now_map, c.tvg_id.as_deref(), &c.name)
                                .is_some()
                        })
                        .or_else(|| self.channels.first())
                        .map(|c| c.channel_key.clone())
                });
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

    fn scroll_schedule_to_live(&self) {
        let now_ts = Utc::now().timestamp();
        if let Some(ix) = epg::live_or_next_index(&self.selected_schedule, now_ts) {
            self.schedule_list_state.scroll_to(ListOffset {
                item_ix: ix,
                offset_in_item: px(0.),
            });
        } else {
            self.schedule_list_state.scroll_to(ListOffset {
                item_ix: 0,
                offset_in_item: px(0.),
            });
        }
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
        self.schedule_list_state.reset(self.selected_schedule.len());
        self.scroll_schedule_to_live();
    }

    fn update_prog_search(&mut self, cx: &mut Context<Self>) {
        let q = self.prog_search_input.read(cx).value().trim().to_string();
        if q.is_empty() {
            self.search_results.clear();
        } else {
            let offset = store::settings_snapshot().epg_offset_hours;
            self.search_results = epg::search_programmes(&q, offset);
        }
        self.search_list_state.reset(self.search_results.len());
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

    fn discover_directory(&mut self, name: String, url: String, cx: &mut Context<Self>) {
        if self.epg_busy.is_some() {
            return;
        }
        self.epg_busy = Some(tf!("Scanning {0}…", name));
        cx.notify();
        cx.spawn(async move |this, cx| {
            let url_bg = url.clone();
            let res = blocking(move || epg::discover_epg_links(&url_bg)).await;
            let _ = this.update(cx, |page, cx| {
                page.epg_busy = None;
                match res {
                    Ok(items) => {
                        let count = items.len();
                        page.discovered_from = Some(name.clone());
                        page.discovered_epgs = items;
                        toast(cx, tf!("Found {0} EPG guides on {1}", count, name));
                        cx.notify();
                    }
                    Err(e) => {
                        toast(cx, tf!("EPG directory scan failed: {0}", e));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn import_discovered_epg(&mut self, name: String, url: String, cx: &mut Context<Self>) {
        if self.epg_busy.is_some() {
            return;
        }
        self.epg_busy = Some(tf!("Refreshing {0}…", name));
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res =
                blocking(move || epg::import_epg_source(&url, Some(&name), false, 0)).await;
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
        // Set busy immediately before opening native file dialog to prevent overlapping pickers.
        self.epg_busy = Some(t("Loading EPG…").to_string());
        cx.notify();
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(t("Import XMLTV EPG (.xml / .xml.gz)").into()),
        });
        cx.spawn(async move |this, cx| {
            let path = rx
                .await
                .ok()
                .and_then(|r| r.ok())
                .flatten()
                .and_then(|v| v.into_iter().next());
            let Some(path) = path else {
                let _ = this.update(cx, |page, cx| {
                    page.epg_busy = None;
                    cx.notify();
                });
                return;
            };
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
        let sources: Vec<EpgSourceRecord> = epg::list_epg_sources()
            .into_iter()
            .filter(|s| s.enabled)
            .collect();
        let n = sources.len();
        self.epg_busy = Some(if n > 0 {
            tf!("Refreshing {0} sources…", n)
        } else {
            t("Syncing EPG URLs from playlists…").to_string()
        });
        cx.notify();
        cx.spawn(async move |this, cx| {
            let (synced, ok, failed, progs) = blocking(move || {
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
                let synced = epg::sync_epg_urls_from_playlists();
                (synced, ok, failed, progs)
            })
            .await;
            let _ = this.update(cx, |page, cx| {
                page.epg_busy = None;
                if ok == 0 && failed == 0 && synced == 0 {
                    toast(cx, t("No EPG sources configured yet"));
                    page.show_sources_drawer = true;
                } else {
                    toast(
                        cx,
                        tf!(
                            "EPG refreshed: {0} ok, {1} failed ({2} programmes)",
                            ok + synced,
                            failed,
                            progs
                        ),
                    );
                }
                page.reload(cx);
                crate::ui::app::notify_catalog_changed(cx);
            });
        })
        .detach();
    }

    fn sync_epg_from_playlists(&mut self, cx: &mut Context<Self>) {
        if self.epg_busy.is_some() {
            return;
        }
        self.epg_busy = Some(t("Syncing EPG URLs from playlists…").to_string());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let added = blocking(epg::sync_epg_urls_from_playlists).await;
            let _ = this.update(cx, |page, cx| {
                page.epg_busy = None;
                page.reload(cx);
                if added > 0 {
                    toast(cx, tf!("Found {0} new EPG URLs from playlists", added));
                    crate::ui::app::notify_catalog_changed(cx);
                } else {
                    toast(cx, t("No valid new EPG sources found in playlists"));
                }
            });
        })
        .detach();
    }

    fn refresh_health_stats(&mut self) {
        let deleted_n = iptv_store::hidden_channel_count();
        let all_ch = iptv_store::query_channels(&ChannelQuery {
            include_hidden_groups: true,
            ..Default::default()
        });
        let (mut ok_n, mut slow_n, mut dead_n, mut unchecked_n) = (0, 0, 0, 0);
        for c in &all_ch {
            match c.health_status {
                Some(HealthStatus::Ok) => ok_n += 1,
                Some(HealthStatus::Slow) => slow_n += 1,
                Some(HealthStatus::Dead) => dead_n += 1,
                None => unchecked_n += 1,
            }
        }
        self.health_stats = (ok_n, slow_n, dead_n, unchecked_n, deleted_n);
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
            let summary = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                health::run_health_scan(target_channels, h_worker)
            }));
            if let Ok(summary) = summary {
                let _ = tx.send(summary);
            }
        });

        cx.spawn(async move |this, cx| loop {
            match rx.try_recv() {
                Ok(Some(summary)) => {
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
                Err(_) => {
                    // Worker thread terminated unexpectedly; clear scanning flag so UI never stalls.
                    let _ = this.update(cx, |page, cx| {
                        page.scan_handle = None;
                        page.reload(cx);
                    });
                    break;
                }
                Ok(None) => {}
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

    fn refresh_selected_group_channels(&mut self, cx: &mut Context<Self>) {
        self.selected_group_channels = match self.selected_group_mgr.as_deref() {
            Some(g) => iptv_store::query_channels(&ChannelQuery {
                group: Some(g),
                include_hidden_groups: true,
                ..Default::default()
            }),
            None => Vec::new(),
        };
        self.refresh_group_add_candidates(cx);
    }

    fn refresh_group_add_candidates(&mut self, cx: &mut Context<Self>) {
        let Some(sel_group) = self.selected_group_mgr.as_deref() else {
            self.group_add_candidates.clear();
            return;
        };
        let q = self.group_add_search_input.read(cx).value().to_string();
        let trimmed = q.trim();
        let rows = iptv_store::query_channels(&ChannelQuery {
            search: trimmed,
            include_hidden_groups: true,
            ..Default::default()
        });
        self.group_add_candidates = rows
            .into_iter()
            .filter(|c| c.group_name != sel_group)
            .take(40)
            .collect();
        cx.notify();
    }

    fn create_group(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.new_group_input.read(cx).value().trim().to_string();
        if name.is_empty() {
            return;
        }
        match iptv_store::create_group(&name) {
            Ok(()) => {
                self.new_group_input
                    .update(cx, |i, cx| i.set_value("", window, cx));
                self.selected_group_mgr = Some(name.clone());
                self.reload(cx);
                crate::ui::app::notify_catalog_changed(cx);
                toast(cx, tf!("Created group \"{0}\"", name));
            }
            Err(e) => toast(cx, format!("{e}")),
        }
    }

    fn start_edit_group(&mut self, group_name: String, window: &mut Window, cx: &mut Context<Self>) {
        self.edit_group_input
            .update(cx, |i, cx| i.set_value(group_name.clone(), window, cx));
        self.editing_group = Some(group_name);
        cx.notify();
    }

    fn save_group_rename(&mut self, cx: &mut Context<Self>) {
        let Some(old_name) = self.editing_group.clone() else {
            return;
        };
        let new_name = self.edit_group_input.read(cx).value().trim().to_string();
        if new_name.is_empty() || new_name == old_name {
            self.editing_group = None;
            cx.notify();
            return;
        }
        match iptv_store::rename_group(&old_name, &new_name) {
            Ok(_) => {
                if self.scan_group.as_deref() == Some(old_name.as_str()) {
                    self.scan_group = Some(new_name.clone());
                }
                if self.selected_group_mgr.as_deref() == Some(old_name.as_str()) {
                    self.selected_group_mgr = Some(new_name.clone());
                }
                self.editing_group = None;
                self.reload(cx);
                crate::ui::app::notify_catalog_changed(cx);
                toast(cx, tf!("Renamed group \"{0}\" → \"{1}\"", old_name, new_name));
            }
            Err(e) => toast(cx, format!("{e}")),
        }
    }

    fn delete_group(&mut self, group_name: String, cx: &mut Context<Self>) {
        match iptv_store::delete_group(&group_name) {
            Ok(removed) => {
                if self.editing_group.as_deref() == Some(group_name.as_str()) {
                    self.editing_group = None;
                }
                if self.scan_group.as_deref() == Some(group_name.as_str()) {
                    self.scan_group = None;
                }
                self.reload(cx);
                crate::ui::app::notify_catalog_changed(cx);
                if removed > 0 {
                    toast(
                        cx,
                        tf!("Deleted group \"{0}\" ({1} channels)", group_name, removed),
                    );
                } else {
                    toast(cx, tf!("Deleted group \"{0}\"", group_name));
                }
            }
            Err(e) => toast(cx, format!("{e}")),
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
            .rounded(p.layout.card_radius)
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
                                    this.sync_epg_from_playlists(cx);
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
            // Built-in EPG online directory scanner (Open-EPG, IPTV-EPG.org, EPG.lat, EPGShare01)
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
                            .child(t("Browse EPG directories:").to_string()),
                    )
                    .children(epg::BUILTIN_EPG_DIRECTORIES.iter().enumerate().map(|(i, dir)| {
                        let active = self.discovered_from.as_deref() == Some(dir.name);
                        let d_name = dir.name.to_string();
                        let d_url = dir.url.to_string();
                        pill_chip(
                            SharedString::from(format!("epg-dir-{i}")),
                            dir.name.to_string(),
                            active,
                            cx,
                            cx.listener(move |this, _, _, cx| {
                                if !busy {
                                    this.discover_directory(d_name.clone(), d_url.clone(), cx);
                                }
                            }),
                        )
                    })),
            )
            .when(!self.discovered_epgs.is_empty(), |d| {
                let q = fold_vietnamese(self.dir_filter_input.read(cx).value().trim());
                let filtered: Vec<&DiscoveredEpg> = self
                    .discovered_epgs
                    .iter()
                    .filter(|item| {
                        q.is_empty()
                            || fold_vietnamese(&item.name).contains(&q)
                            || item.url.to_ascii_lowercase().contains(&q)
                    })
                    .collect();
                let shown_count = filtered.len();
                let total_count = self.discovered_epgs.len();
                let from_lbl = self.discovered_from.clone().unwrap_or_default();

                d.child(
                    div()
                        .p_3()
                        .rounded_lg()
                        .bg(p.bg)
                        .border_1()
                        .border_color(p.border)
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(p.text)
                                        .child(tf!(
                                            "{0}: showing {1}/{2} guides",
                                            from_lbl,
                                            shown_count,
                                            total_count
                                        )),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            div()
                                                .w(px(260.))
                                                .child(Input::new(&self.dir_filter_input)),
                                        )
                                        .child(
                                            icon_button("epg-dir-close", "x", cx).on_click(
                                                cx.listener(|this, _, _, cx| {
                                                    this.discovered_epgs.clear();
                                                    this.discovered_from = None;
                                                    cx.notify();
                                                }),
                                            ),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .id("epg-dir-results")
                                .max_h(px(210.))
                                .overflow_y_scroll()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .when(filtered.is_empty(), |box_d| {
                                    box_d.child(
                                        div()
                                            .py_4()
                                            .text_center()
                                            .text_xs()
                                            .text_color(p.text3)
                                            .child(t("No matching EPG files").to_string()),
                                    )
                                })
                                .children(filtered.into_iter().take(120).enumerate().map(
                                    |(idx, item)| {
                                        let added =
                                            self.epg_sources.iter().any(|s| s.location == item.url);
                                        let i_name = item.name.clone();
                                        let i_url = item.url.clone();
                                        div()
                                            .px_2p5()
                                            .py_1p5()
                                            .rounded_md()
                                            .bg(p.surface)
                                            .border_1()
                                            .border_color(p.border)
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap_2()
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
                                                            .gap_1p5()
                                                            .child(
                                                                div()
                                                                    .text_xs()
                                                                    .font_weight(FontWeight::MEDIUM)
                                                                    .text_color(p.text)
                                                                    .truncate()
                                                                    .child(item.name.clone()),
                                                            )
                                                            .child(
                                                                div()
                                                                    .px_1()
                                                                    .rounded_sm()
                                                                    .bg(p.chip)
                                                                    .text_xs()
                                                                    .text_color(p.text3)
                                                                    .child(if item.is_gzip {
                                                                        ".xml.gz"
                                                                    } else {
                                                                        ".xml"
                                                                    }),
                                                            ),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_xs()
                                                            .text_color(p.text3)
                                                            .truncate()
                                                            .child(item.url.clone()),
                                                    ),
                                            )
                                            .child(action_btn(
                                                SharedString::from(format!("epg-dir-add-{idx}")),
                                                if added { "check" } else { "plus" },
                                                if added { t("Reload") } else { t("Add") },
                                                !added,
                                                cx,
                                                cx.listener(move |this, _, _, cx| {
                                                    if !busy {
                                                        this.import_discovered_epg(
                                                            i_name.clone(),
                                                            i_url.clone(),
                                                            cx,
                                                        );
                                                    }
                                                }),
                                            ))
                                    },
                                )),
                        ),
                )
            })
            // Manual URL / scan input section
            .child(
                div()
                    .pt_2p5()
                    .border_t_1()
                    .border_color(p.border)
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.text2)
                            .child(t("Add manually:").to_string()),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().w(px(200.)).child(Input::new(&self.epg_name_input)))
                            .child(div().flex_1().child(Input::new(&self.epg_url_input)))
                            .child(action_btn(
                                "epg-scan-url",
                                "search",
                                t("Scan page"),
                                false,
                                cx,
                                cx.listener(move |this, _, _, cx| {
                                    if !busy {
                                        let url =
                                            this.epg_url_input.read(cx).value().trim().to_string();
                                        if !url.is_empty() {
                                            let host = url::Url::parse(&url)
                                                .ok()
                                                .and_then(|u| u.host_str().map(str::to_string))
                                                .unwrap_or_else(|| "Directory".into());
                                            this.discover_directory(host, url, cx);
                                        }
                                    }
                                }),
                            ))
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
                    ),
            );

        if self.epg_sources.is_empty() {
            box_d = box_d.child(
                div()
                    .pt_2p5()
                    .border_t_1()
                    .border_color(p.border)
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
                    .pt_2p5()
                    .border_t_1()
                    .border_color(p.border)
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.text2)
                            .child(t("Configured sources:").to_string()),
                    )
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
                            .flex_1()
                            .max_w(px(400.))
                            .min_w(px(200.))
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
                    .rounded(p.layout.card_radius)
                    .bg(p.surface)
                    .border_1()
                    .border_color(p.border)
                    .overflow_hidden()
                    .child(if self.search_results.is_empty() {
                        div()
                            .p_4()
                            .py_8()
                            .text_center()
                            .text_sm()
                            .text_color(p.text2)
                            .child(t("No matching programmes found").to_string())
                            .into_any_element()
                    } else {
                        let results = Arc::new(self.search_results.clone());
                        let total = results.len();
                        let channels = Arc::new(self.channels.clone());
                        let live_urls = Arc::new(self.catchup_live_urls.clone());
                        list(self.search_list_state.clone(), move |i, _window, cx| {
                            let Some(prog) = results.get(i) else {
                                return div().into_any_element();
                            };
                            let matched_ch = channels.iter().find(|c| {
                                c.tvg_id.as_deref().is_some_and(|id| {
                                    id.eq_ignore_ascii_case(&prog.channel_id)
                                }) || c.name.eq_ignore_ascii_case(&prog.channel_id)
                            });
                            let live_url = matched_ch
                                .and_then(|c| live_urls.get(&c.id).map(String::as_str));
                            div()
                                .w_full()
                                .px_4()
                                .pt(if i == 0 { px(16.) } else { px(8.) })
                                .pb(if i + 1 == total { px(16.) } else { px(0.) })
                                .child(render_programme_card(
                                    SharedString::from(format!("epg-sr-{i}")),
                                    prog,
                                    now_ts,
                                    matched_ch.cloned(),
                                    live_url,
                                    true,
                                    cx,
                                ))
                                .into_any_element()
                        })
                        .size_full()
                        .into_any_element()
                    }),
            );
        } else {
            // Two-pane channel list (virtualized) + day schedule timeline
            let ch_count = self.channels.len();
            let left_pane = div()
                .w(px(280.))
                .flex_none()
                .h_full()
                .rounded(p.layout.card_radius)
                .bg(p.surface)
                .border_1()
                .border_color(p.border)
                .overflow_hidden()
                .child(if ch_count == 0 {
                    div()
                        .p_4()
                        .text_xs()
                        .text_color(p.text2)
                        .text_center()
                        .child(t("No playlists loaded yet").to_string())
                        .into_any_element()
                } else {
                    let channels = Arc::new(self.channels.clone());
                    let epg_now = Arc::new(self.epg_now_map.clone());
                    let sel_key = self.selected_channel_key.clone();
                    let page_weak = cx.entity().downgrade();
                    uniform_list("epg-ch-list", ch_count, move |range, _window, cx| {
                        let p = pal(cx);
                        range
                            .map(|idx| {
                                let ch = &channels[idx];
                                let is_sel =
                                    sel_key.as_deref() == Some(ch.channel_key.as_str());
                                let now_prog = epg::lookup_in_map(
                                    &epg_now,
                                    ch.tvg_id.as_deref(),
                                    &ch.name,
                                );
                                let key = ch.channel_key.clone();
                                let weak = page_weak.clone();
                                div()
                                    .h(px(48.))
                                    .w_full()
                                    .px_2()
                                    .py(px(2.))
                                    .child(
                                        div()
                                            .id(SharedString::from(format!("epg-ch-{}", ch.id)))
                                            .size_full()
                                            .px_2p5()
                                            .py_1()
                                            .rounded_lg()
                                            .cursor_pointer()
                                            .flex()
                                            .flex_col()
                                            .justify_center()
                                            .gap_0p5()
                                            .when(is_sel, |d| d.bg(p.hover))
                                            .when(!is_sel, |d| {
                                                d.hover(move |s| s.bg(p.surface2))
                                            })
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
                                                            .child(format!(
                                                                "{} · {}",
                                                                ch.number, ch.name
                                                            )),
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
                                            .on_click(move |_, _, cx| {
                                                if let Some(pg) = weak.upgrade() {
                                                    let k = key.clone();
                                                    pg.update(cx, |this, cx| {
                                                        this.selected_channel_key = Some(k);
                                                        this.reload_selected_schedule();
                                                        cx.notify();
                                                    });
                                                }
                                            }),
                                    )
                            })
                            .collect()
                    })
                    .size_full()
                    .into_any_element()
                });

            let right_pane = div()
                .flex_1()
                .min_w_0()
                .h_full()
                .rounded(p.layout.card_radius)
                .bg(p.surface)
                .border_1()
                .border_color(p.border)
                .overflow_hidden()
                .flex()
                .flex_col()
                .when_some(selected_channel.clone(), |d, ch| {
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
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .flex_none()
                                    .when(
                                        epg::live_or_next_index(&self.selected_schedule, now_ts)
                                            .is_some(),
                                        |row| {
                                            row.child(action_btn(
                                                "epg-guide-jump-now",
                                                "circle-dot",
                                                t("Now"),
                                                false,
                                                cx,
                                                cx.listener(|this, _, _, cx| {
                                                    this.scroll_schedule_to_live();
                                                    cx.notify();
                                                }),
                                            ))
                                        },
                                    )
                                    .child(action_btn(
                                        "epg-watch-ch",
                                        "play-fill",
                                        t("Watch channel"),
                                        true,
                                        cx,
                                        move |_, window, cx| {
                                            crate::ui::app::play_channel_with_history(
                                                ch_play.clone(),
                                                cx,
                                            );
                                            crate::ui::app::go_to(
                                                crate::ui::app::Route::Tv,
                                                window,
                                                cx,
                                            );
                                        },
                                    )),
                            ),
                    )
                })
                .child(if self.selected_schedule.is_empty() {
                    div()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .py_10()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap_2()
                        .child(icon("calendar").size_8().text_color(p.text3))
                        .child(
                            div()
                                .text_sm()
                                .text_color(p.text2)
                                .child(
                                    t("No EPG schedule available for this channel").to_string(),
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
                        )
                        .into_any_element()
                } else {
                    let sched = Arc::new(self.selected_schedule.clone());
                    let total = sched.len();
                    let sel_ch = selected_channel.clone();
                    let live_url = selected_channel
                        .as_ref()
                        .and_then(|c| self.catchup_live_urls.get(&c.id).cloned());
                    div()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .child(
                            list(self.schedule_list_state.clone(), move |i, _window, cx| {
                                let Some(prog) = sched.get(i) else {
                                    return div().into_any_element();
                                };
                                div()
                                    .w_full()
                                    .px_4()
                                    .pt_2()
                                    .pb(if i + 1 == total { px(16.) } else { px(0.) })
                                    .child(render_programme_card(
                                        SharedString::from(format!("epg-slot-{i}")),
                                        prog,
                                        now_ts,
                                        sel_ch.clone(),
                                        live_url.as_deref(),
                                        false,
                                        cx,
                                    ))
                                    .into_any_element()
                            })
                            .size_full(),
                        )
                        .into_any_element()
                });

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

    fn render_recordings_tab(&self, cx: &mut Context<Self>) -> Div {
        let p = pal(cx);
        let active_jobs = record::active_job_count();
        let rec_dir = record::recordings_dir();
        let rec_dir_str = rec_dir.to_string_lossy().into_owned();
        let rec_dir_open = rec_dir.clone();

        let header = div()
            .p_4()
            .rounded(p.layout.card_radius)
            .bg(p.surface)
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
                    .gap_0p5()
                    .min_w_0()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_base()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.text)
                                    .child(t("Recording Scheduler").to_string()),
                            )
                            .when(active_jobs > 0, |d| {
                                d.child(
                                    div()
                                        .px_2()
                                        .py_0p5()
                                        .rounded_full()
                                        .bg(rgb(0xdc2626))
                                        .text_xs()
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(white())
                                        .child(tf!("{0} recording", active_jobs)),
                                )
                            }),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(p.text2)
                            .truncate()
                            .child(tf!("Output folder: {0}", rec_dir_str)),
                    ),
            )
            .child(action_btn(
                "rec-open-dir",
                "folder-open",
                t("Open folder"),
                false,
                cx,
                move |_, _, _| {
                    let _ = open::that_detached(&rec_dir_open);
                },
            ));

        let list = div()
            .p_4()
            .rounded(p.layout.card_radius)
            .bg(p.surface)
            .border_1()
            .border_color(p.border)
            .flex()
            .flex_col()
            .gap_2()
            .when(self.scheduled_recs.is_empty(), |d| {
                d.child(
                    div()
                        .py_8()
                        .text_center()
                        .text_sm()
                        .text_color(p.text2)
                        .child(
                            t("No scheduled recordings yet. Click 'Schedule' on any upcoming programme in the EPG Guide.")
                                .to_string(),
                        ),
                )
            })
            .children(self.scheduled_recs.iter().map(|rec| {
                let id = rec.id;
                let st = rec.status_enum();
                let (st_label, st_color) = match st {
                    ScheduleStatus::Pending => (t("Pending"), rgb(0x3b82f6)),
                    ScheduleStatus::Recording => (t("Recording"), rgb(0xef4444)),
                    ScheduleStatus::Done => (t("Done"), rgb(0x22c55e)),
                    ScheduleStatus::Failed => (t("Failed"), rgb(0xf97316)),
                    ScheduleStatus::Cancelled => (t("Cancelled"), rgb(0x9ca3af)),
                };
                div()
                    .px_3()
                    .py_2p5()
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
                            .gap_0p5()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .px_1p5()
                                            .py_0p5()
                                            .rounded_sm()
                                            .bg(st_color)
                                            .text_xs()
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(white())
                                            .child(st_label.to_string()),
                                    )
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(p.text)
                                            .truncate()
                                            .child(rec.title.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(p.text2)
                                    .child(format!(
                                        "{} · {} {} – {}",
                                        rec.channel_name,
                                        format_day(rec.start_ts),
                                        format_hm(rec.start_ts),
                                        format_hm(rec.stop_ts)
                                    )),
                            )
                            .when_some(rec.output_path.clone(), |d, path| {
                                d.child(
                                    div()
                                        .text_xs()
                                        .text_color(p.text3)
                                        .truncate()
                                        .child(path),
                                )
                            })
                            .when_some(rec.last_error.clone(), |d, err| {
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
                            .gap_1()
                            .when(st == ScheduleStatus::Recording, |d| {
                                d.child(action_btn(
                                    SharedString::from(format!("rec-stop-{id}")),
                                    "square",
                                    t("Stop"),
                                    false,
                                    cx,
                                    cx.listener(move |this, _, _, cx| {
                                        record::stop_background_job(id);
                                        this.reload(cx);
                                    }),
                                ))
                            })
                            .child(
                                icon_button(
                                    SharedString::from(format!("rec-del-{id}")),
                                    "trash-2",
                                    cx,
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let _ = record::delete_scheduled_recording(id);
                                    this.reload(cx);
                                })),
                            ),
                    )
            }));

        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(
                page_scroll("epg-rec-scroll", &self.scroll_main)
                    .flex_col()
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .justify_center()
                            .child(
                                div()
                                    .w_full()
                                    .max_w(px(1160.))
                                    .px_6()
                                    .py_5()
                                    .flex()
                                    .flex_col()
                                    .gap_4()
                                    .child(header)
                                    .child(list),
                            ),
                    ),
            )
    }

    fn render_health_tab(&self, cx: &mut Context<Self>) -> Div {
        let p = pal(cx);
        let settings = store::settings_snapshot();
        let hide_dead = settings.hide_dead_channels;
        let hide_slow = settings.hide_slow_channels;
        let scanning = self.scan_handle.is_some();
        let (ok_n, slow_n, dead_n, unchecked_n, deleted_n) = self.health_stats;

        let health_card = div()
            .p_4()
            .rounded(p.layout.card_radius)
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
            // Target group selector chips (compact bounded scroll strip)
            .child(
                div()
                    .id("health-scan-scope")
                    .pt_2p5()
                    .border_t_1()
                    .border_color(p.border)
                    .max_h(px(76.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_1p5()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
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
            // Summary badges row
            .child(
                div()
                    .pt_2p5()
                    .border_t_1()
                    .border_color(p.border)
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap_2()
                    .child(stat_dot_badge(p.status_live, tf!("OK: {0}", ok_n), cx))
                    .child(stat_dot_badge(p.accent_4k, tf!("Slow: {0}", slow_n), cx))
                    .child(stat_dot_badge(p.status_rec, tf!("Dead: {0}", dead_n), cx))
                    .child(stat_dot_badge(
                        p.text3,
                        tf!("Unchecked: {0}", unchecked_n),
                        cx,
                    )),
            )
            // Visibility toggles row (separated from destructive cleanup)
            .child(
                div()
                    .pt_2p5()
                    .border_t_1()
                    .border_color(p.border)
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.text2)
                            .mr_1()
                            .child(t("Visibility:").to_string()),
                    )
                    .child(
                        div()
                            .id("toggle-hide-dead")
                            .px_3()
                            .py_1p5()
                            .rounded(p.layout.btn_radius)
                            .border_1()
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .when(hide_dead, |d| {
                                d.bg(p.accent.opacity(0.15))
                                    .border_color(p.border_active)
                                    .text_color(p.accent)
                            })
                            .when(!hide_dead, |d| {
                                d.bg(p.surface2)
                                    .border_color(p.border)
                                    .text_color(p.text)
                                    .hover(move |s| s.bg(p.hover).border_color(p.border_strong))
                            })
                            .child(icon(if hide_dead { "eye-off" } else { "eye" }).size_3p5())
                            .child(t("Hide dead channels & sources").to_string())
                            .on_click(cx.listener(|this, _, _, cx| {
                                store::update_settings(|s| {
                                    s.hide_dead_channels = !s.hide_dead_channels;
                                });
                                this.reload(cx);
                                crate::ui::app::notify_catalog_changed(cx);
                            })),
                    )
                    .child(
                        div()
                            .id("toggle-hide-slow")
                            .px_3()
                            .py_1p5()
                            .rounded(p.layout.btn_radius)
                            .border_1()
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .when(hide_slow, |d| {
                                d.bg(p.accent.opacity(0.15))
                                    .border_color(p.border_active)
                                    .text_color(p.accent)
                            })
                            .when(!hide_slow, |d| {
                                d.bg(p.surface2)
                                    .border_color(p.border)
                                    .text_color(p.text)
                                    .hover(move |s| s.bg(p.hover).border_color(p.border_strong))
                            })
                            .child(icon(if hide_slow { "eye-off" } else { "eye" }).size_3p5())
                            .child(t("Hide slow channels & sources").to_string())
                            .on_click(cx.listener(|this, _, _, cx| {
                                store::update_settings(|s| {
                                    s.hide_slow_channels = !s.hide_slow_channels;
                                });
                                this.reload(cx);
                                crate::ui::app::notify_catalog_changed(cx);
                            })),
                    ),
            )
            // Destructive cleanup row: Delete dead / Delete slow / Restore deleted
            .when(dead_n > 0 || slow_n > 0 || deleted_n > 0, |d| {
                d.child(
                    div()
                        .pt_2p5()
                        .border_t_1()
                        .border_color(p.border)
                        .flex()
                        .items_center()
                        .flex_wrap()
                        .gap_2()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(p.text2)
                                .mr_1()
                                .child(t("Cleanup:").to_string()),
                        )
                        .when(dead_n > 0, |row| {
                            row.child(
                                div()
                                    .id("delete-dead-ch")
                                    .px_3()
                                    .py_1p5()
                                    .rounded(p.layout.btn_radius)
                                    .bg(p.status_rec.opacity(0.16))
                                    .border_1()
                                    .border_color(p.status_rec.opacity(0.45))
                                    .hover(move |s| s.bg(p.status_rec.opacity(0.26)))
                                    .text_color(p.status_rec)
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(icon("trash-2").size_3p5().text_color(p.status_rec))
                                    .child(tf!("Delete dead channels ({0})", dead_n))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        match iptv_store::delete_channels_by_health(HealthStatus::Dead)
                                        {
                                            Ok((ch_n, st_n)) => {
                                                toast(
                                                    cx,
                                                    tf!(
                                                        "Deleted {0} dead channels ({1} streams)",
                                                        ch_n,
                                                        st_n
                                                    ),
                                                );
                                                this.reload(cx);
                                                crate::ui::app::notify_catalog_changed(cx);
                                            }
                                            Err(e) => toast(cx, format!("{e}")),
                                        }
                                    })),
                            )
                        })
                        .when(slow_n > 0, |row| {
                            row.child(
                                div()
                                    .id("delete-slow-ch")
                                    .px_3()
                                    .py_1p5()
                                    .rounded(p.layout.btn_radius)
                                    .bg(p.accent_4k.opacity(0.16))
                                    .border_1()
                                    .border_color(p.accent_4k.opacity(0.45))
                                    .hover(move |s| s.bg(p.accent_4k.opacity(0.26)))
                                    .text_color(p.accent_4k)
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(icon("trash-2").size_3p5().text_color(p.accent_4k))
                                    .child(tf!("Delete slow channels ({0})", slow_n))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        match iptv_store::delete_channels_by_health(HealthStatus::Slow)
                                        {
                                            Ok((ch_n, st_n)) => {
                                                toast(
                                                    cx,
                                                    tf!(
                                                        "Deleted {0} slow channels ({1} streams)",
                                                        ch_n,
                                                        st_n
                                                    ),
                                                );
                                                this.reload(cx);
                                                crate::ui::app::notify_catalog_changed(cx);
                                            }
                                            Err(e) => toast(cx, format!("{e}")),
                                        }
                                    })),
                            )
                        })
                        .when(deleted_n > 0, |row| {
                            row.child(action_btn(
                                "restore-deleted-ch",
                                "rotate-cw",
                                tf!("Restore deleted ({0})", deleted_n),
                                false,
                                cx,
                                cx.listener(|this, _, _, cx| {
                                    if let Ok(n) = iptv_store::restore_deleted_channels() {
                                        toast(cx, tf!("Restored {0} deleted channels", n));
                                        this.reload(cx);
                                        crate::ui::app::notify_catalog_changed(cx);
                                    }
                                }),
                            ))
                        }),
                )
            })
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

        // Full 2-pane Channel Groups Manager (Left: groups CRUD, Right: view/add/remove channels in group)
        let sel_group = self.selected_group_mgr.clone();
        let editing = self.editing_group.clone();
        let add_q_active = !self.group_add_search_input.read(cx).value().trim().is_empty();

        let groups_left = div()
            .w(px(360.))
            .flex_none()
            .flex()
            .flex_col()
            .gap_2p5()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().child(Input::new(&self.new_group_input)))
                    .child(action_btn(
                        "grp-create",
                        "plus",
                        t("Add group"),
                        true,
                        cx,
                        cx.listener(|this, _, window, cx| this.create_group(window, cx)),
                    )),
            )
            .when(self.all_groups.is_empty(), |d| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(p.text3)
                        .child(t("No playlists loaded yet").to_string()),
                )
            })
            .when(!self.all_groups.is_empty(), |d| {
                d.child(
                    div()
                        .id("grp-mgr-list")
                        .max_h(px(460.))
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .gap_1p5()
                        .children(self.all_groups.iter().enumerate().map(|(i, (g, cnt, hidden))| {
                            let is_editing = editing.as_deref() == Some(g.as_str());
                            let is_sel = sel_group.as_deref() == Some(g.as_str());
                            let g_sel = g.clone();
                            let g_vis = g.clone();
                            let g_edit = g.clone();
                            let g_del = g.clone();
                            let next_hidden = !*hidden;

                            if is_editing {
                                div()
                                    .px_2p5()
                                    .py_2()
                                    .rounded_lg()
                                    .bg(p.surface2)
                                    .border_1()
                                    .border_color(p.accent)
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .child(div().flex_1().child(Input::new(&self.edit_group_input)))
                                    .child(action_btn(
                                        SharedString::from(format!("grp-save-{i}")),
                                        "check",
                                        t("Save"),
                                        true,
                                        cx,
                                        cx.listener(|this, _, _, cx| this.save_group_rename(cx)),
                                    ))
                                    .child(icon_button(
                                        SharedString::from(format!("grp-cancel-{i}")),
                                        "x",
                                        cx,
                                    )
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.editing_group = None;
                                        cx.notify();
                                    })))
                                    .into_any_element()
                            } else {
                                div()
                                    .id(SharedString::from(format!("grp-row-{i}")))
                                    .px_2p5()
                                    .py_1p5()
                                    .rounded_lg()
                                    .cursor_pointer()
                                    .border_1()
                                    .border_color(if is_sel { p.accent } else { p.border })
                                    .when(is_sel, |row| row.bg(p.hover))
                                    .when(!is_sel && *hidden, |row| {
                                        row.bg(p.bg).hover(move |s| s.bg(p.surface2))
                                    })
                                    .when(!is_sel && !*hidden, |row| {
                                        row.bg(p.surface2).hover(move |s| s.bg(p.hover))
                                    })
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap_2()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.selected_group_mgr = Some(g_sel.clone());
                                        this.refresh_selected_group_channels(cx);
                                    }))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_2()
                                            .min_w_0()
                                            .flex_1()
                                            .child(
                                                icon(if *hidden { "eye-off" } else { "eye" })
                                                    .size_3p5()
                                                    .text_color(if *hidden {
                                                        p.text3
                                                    } else {
                                                        p.accent
                                                    }),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .font_weight(if is_sel {
                                                        FontWeight::SEMIBOLD
                                                    } else {
                                                        FontWeight::MEDIUM
                                                    })
                                                    .text_color(if *hidden {
                                                        p.text3
                                                    } else {
                                                        p.text
                                                    })
                                                    .truncate()
                                                    .child(g.clone()),
                                            )
                                            .child(
                                                div()
                                                    .px_1p5()
                                                    .py_0p5()
                                                    .rounded_sm()
                                                    .bg(p.chip)
                                                    .text_xs()
                                                    .text_color(p.text2)
                                                    .child(format!("{cnt}")),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_0p5()
                                            .flex_none()
                                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                cx.stop_propagation();
                                            })
                                            .child(
                                                icon_button(
                                                    SharedString::from(format!("grp-vis-{i}")),
                                                    if *hidden { "eye-off" } else { "eye" },
                                                    cx,
                                                )
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    cx.stop_propagation();
                                                    let _ = iptv_store::set_group_hidden(
                                                        &g_vis,
                                                        next_hidden,
                                                    );
                                                    this.reload(cx);
                                                    crate::ui::app::notify_catalog_changed(cx);
                                                })),
                                            )
                                            .child(
                                                icon_button(
                                                    SharedString::from(format!("grp-edit-{i}")),
                                                    "pencil",
                                                    cx,
                                                )
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        cx.stop_propagation();
                                                        this.start_edit_group(
                                                            g_edit.clone(),
                                                            window,
                                                            cx,
                                                        );
                                                    },
                                                )),
                                            )
                                            .child(
                                                icon_button(
                                                    SharedString::from(format!("grp-del-{i}")),
                                                    "trash-2",
                                                    cx,
                                                )
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    cx.stop_propagation();
                                                    this.delete_group(g_del.clone(), cx);
                                                })),
                                            ),
                                    )
                                    .into_any_element()
                            }
                        })),
                )
            });

        let groups_right = div()
            .flex_1()
            .min_w_0()
            .p_3()
            .rounded(p.layout.card_radius)
            .bg(p.bg)
            .border_1()
            .border_color(p.border)
            .flex()
            .flex_col()
            .gap_3()
            .child(match sel_group.clone() {
                None => div()
                    .py_8()
                    .text_center()
                    .text_xs()
                    .text_color(p.text3)
                    .child(t("Select a group to view or edit its channels").to_string())
                    .into_any_element(),
                Some(active_grp) => {
                    let grp_ch_count = self.selected_group_channels.len();
                    let show_candidates = add_q_active || grp_ch_count == 0;
                    div()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(p.text)
                                        .truncate()
                                        .child(tf!(
                                            "Channels in \"{0}\" ({1})",
                                            active_grp,
                                            grp_ch_count
                                        )),
                                ),
                        )
                        // Search & add channels into this group
                        .child(Input::new(&self.group_add_search_input))
                        .when(show_candidates && !self.group_add_candidates.is_empty(), |box_c| {
                            let target_grp = active_grp.clone();
                            box_c.child(
                                div()
                                    .p_2()
                                    .rounded_lg()
                                    .bg(p.surface)
                                    .border_1()
                                    .border_color(p.border)
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(p.text2)
                                            .px_1()
                                            .child(t("Add channels to this group:").to_string()),
                                    )
                                    .child(
                                        div()
                                            .id("grp-add-candidates")
                                            .max_h(px(150.))
                                            .overflow_y_scroll()
                                            .flex()
                                            .flex_col()
                                            .gap_1()
                                            .children(self.group_add_candidates.iter().enumerate().map(
                                                |(ci, ch)| {
                                                    let key = ch.channel_key.clone();
                                                    let ch_name = ch.name.clone();
                                                    let tgt = target_grp.clone();
                                                    div()
                                                        .px_2()
                                                        .py_1()
                                                        .rounded_md()
                                                        .bg(p.surface2)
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
                                                                .flex_1()
                                                                .child(
                                                                    div()
                                                                        .text_xs()
                                                                        .text_color(p.text3)
                                                                        .w(px(30.))
                                                                        .flex_none()
                                                                        .child(format!(
                                                                            "#{}",
                                                                            ch.number
                                                                        )),
                                                                )
                                                                .child(
                                                                    div()
                                                                        .text_xs()
                                                                        .text_color(p.text)
                                                                        .truncate()
                                                                        .child(ch.name.clone()),
                                                                )
                                                                .child(
                                                                    div()
                                                                        .text_xs()
                                                                        .text_color(p.text3)
                                                                        .truncate()
                                                                        .child(format!(
                                                                            "· {}",
                                                                            ch.group_name
                                                                        )),
                                                                ),
                                                        )
                                                        .child(action_btn(
                                                            SharedString::from(format!(
                                                                "grp-add-ch-{ci}"
                                                            )),
                                                            "plus",
                                                            t("Add"),
                                                            true,
                                                            cx,
                                                            cx.listener(move |this, _, _, cx| {
                                                                if let Ok(()) =
                                                                    iptv_store::set_channel_group(
                                                                        &key,
                                                                        Some(&tgt),
                                                                    )
                                                                {
                                                                    this.reload(cx);
                                                                    crate::ui::app::notify_catalog_changed(cx);
                                                                    toast(
                                                                        cx,
                                                                        tf!(
                                                                            "Added \"{0}\" to \"{1}\"",
                                                                            ch_name,
                                                                            tgt
                                                                        ),
                                                                    );
                                                                }
                                                            }),
                                                        ))
                                                },
                                            )),
                                    ),
                            )
                        })
                        // Current channels in selected group
                        .child(if self.selected_group_channels.is_empty() {
                            div()
                                .py_6()
                                .text_center()
                                .text_xs()
                                .text_color(p.text3)
                                .child(
                                    t("This group has no channels yet. Search above to add channels.")
                                        .to_string(),
                                )
                                .into_any_element()
                        } else {
                            let members = Arc::new(self.selected_group_channels.clone());
                            let m_count = members.len();
                            let list_h = ((m_count as f32) * 40.0).min(310.0);
                            let grp_for_rm = active_grp.clone();
                            let page_weak = cx.entity().downgrade();
                            div()
                                .h(px(list_h))
                                .w_full()
                                .child(
                                    uniform_list("grp-ch-members-list", m_count, move |range, _window, cx| {
                                        let p = pal(cx);
                                        range
                                            .map(|mi| {
                                                let ch = &members[mi];
                                                let ch_play = ch.clone();
                                                let ch_name = ch.name.clone();
                                                let key_rm = ch.channel_key.clone();
                                                let g_rm = grp_for_rm.clone();
                                                let weak = page_weak.clone();
                                                let dot = match ch.health_status {
                                                    Some(HealthStatus::Ok) => Some(p.status_live),
                                                    Some(HealthStatus::Slow) => Some(p.accent_4k),
                                                    Some(HealthStatus::Dead) => Some(p.status_rec),
                                                    None => None,
                                                };
                                                div()
                                                    .h(px(40.))
                                                    .w_full()
                                                    .pb_1()
                                                    .child(
                                                        div()
                                                            .size_full()
                                                            .px_2p5()
                                                            .rounded(p.layout.btn_radius)
                                                            .bg(p.surface)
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
                                                                    .flex_1()
                                                                    .child(
                                                                        div()
                                                                            .font_family(MONO_FONT)
                                                                            .text_xs()
                                                                            .text_color(p.text3)
                                                                            .w(px(32.))
                                                                            .flex_none()
                                                                            .child(format!(
                                                                                "#{}",
                                                                                ch.number
                                                                            )),
                                                                    )
                                                                    .when_some(dot, |el, col| {
                                                                        el.child(
                                                                            div()
                                                                                .size(px(7.))
                                                                                .flex_none()
                                                                                .rounded_full()
                                                                                .bg(col),
                                                                        )
                                                                    })
                                                                    .child(
                                                                        div()
                                                                            .text_xs()
                                                                            .font_weight(
                                                                                FontWeight::MEDIUM,
                                                                            )
                                                                            .text_color(p.text)
                                                                            .truncate()
                                                                            .child(ch.name.clone()),
                                                                    ),
                                                            )
                                                            .child(
                                                                div()
                                                                    .flex()
                                                                    .items_center()
                                                                    .gap_0p5()
                                                                    .flex_none()
                                                                    .child(
                                                                        icon_button(
                                                                            SharedString::from(
                                                                                format!(
                                                                                    "grp-ch-play-{mi}"
                                                                                ),
                                                                            ),
                                                                            "play-fill",
                                                                            cx,
                                                                        )
                                                                        .on_click(
                                                                            move |_, window, cx| {
                                                                                crate::ui::app::play_channel_with_history(
                                                                                    ch_play.clone(),
                                                                                    cx,
                                                                                );
                                                                                crate::ui::app::go_to(
                                                                                    crate::ui::app::Route::Tv,
                                                                                    window,
                                                                                    cx,
                                                                                );
                                                                            },
                                                                        ),
                                                                    )
                                                                    .child(
                                                                        icon_button(
                                                                            SharedString::from(
                                                                                format!(
                                                                                    "grp-ch-rm-{mi}"
                                                                                ),
                                                                            ),
                                                                            "x",
                                                                            cx,
                                                                        )
                                                                        .on_click(move |_, _, cx| {
                                                                            if let Some(pg) =
                                                                                weak.upgrade()
                                                                            {
                                                                                let key_rm =
                                                                                    key_rm.clone();
                                                                                let g_rm =
                                                                                    g_rm.clone();
                                                                                let ch_name =
                                                                                    ch_name.clone();
                                                                                pg.update(
                                                                                    cx,
                                                                                    |this, cx| {
                                                                                        if let Ok(out) =
                                                                                            iptv_store::remove_channel_from_group(
                                                                                                &key_rm,
                                                                                                &g_rm,
                                                                                            )
                                                                                        {
                                                                                            this.reload(cx);
                                                                                            crate::ui::app::notify_catalog_changed(cx);
                                                                                            let msg = match out {
                                                                                                iptv_store::RemoveFromGroupOutcome::ReturnedToOriginal(orig) => {
                                                                                                    tf!("Removed \"{0}\" (returned to \"{1}\")", ch_name, orig)
                                                                                                }
                                                                                                iptv_store::RemoveFromGroupOutcome::MovedToUncategorized => {
                                                                                                    tf!("Removed \"{0}\" from \"{1}\"", ch_name, g_rm)
                                                                                                }
                                                                                                iptv_store::RemoveFromGroupOutcome::Hidden => {
                                                                                                    tf!("Deleted channel \"{0}\"", ch_name)
                                                                                                }
                                                                                            };
                                                                                            toast(cx, msg);
                                                                                        }
                                                                                    },
                                                                                );
                                                                            }
                                                                        }),
                                                                    ),
                                                            ),
                                                    )
                                            })
                                            .collect()
                                    })
                                    .size_full(),
                                )
                                .into_any_element()
                        })
                        .into_any_element()
                }
            });

        let groups_card = div()
            .p_4()
            .rounded(p.layout.card_radius)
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
                            .child(t("Channel Groups").to_string()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(p.text2)
                            .child(
                                t("Select a group to view its channels, add or remove channels, rename, hide, or delete groups.")
                                    .to_string(),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap_4()
                    .child(groups_left)
                    .child(groups_right),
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
                            .w_full()
                            .flex()
                            .justify_center()
                            .child(
                                div()
                                    .w_full()
                                    .max_w(px(1160.))
                                    .px_6()
                                    .py_5()
                                    .flex()
                                    .flex_col()
                                    .gap_4()
                                    .child(health_card)
                                    .child(groups_card),
                            ),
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
            .rounded(p.layout.card_radius)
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
            // Channels inside the selected list with Up / Down manual ordering (virtualized)
            .child(if self.selected_list_channels.is_empty() {
                div()
                    .py_6()
                    .text_center()
                    .text_xs()
                    .text_color(p.text3)
                    .child(
                        t("No channels in this list yet. Select a channel on the right to add it.")
                            .to_string(),
                    )
                    .into_any_element()
            } else {
                let items = Arc::new(self.selected_list_channels.clone());
                let total = items.len();
                let list_h = ((total as f32) * 46.0).min(420.0);
                let page_weak = cx.entity().downgrade();
                div()
                    .h(px(list_h))
                    .w_full()
                    .child(
                        uniform_list("fav-list-ch-list", total, move |range, _window, cx| {
                            let p = pal(cx);
                            range
                                .map(|i| {
                                    let ch = &items[i];
                                    let key_up = ch.channel_key.clone();
                                    let key_dn = ch.channel_key.clone();
                                    let key_rm = ch.channel_key.clone();
                                    let ch_play = ch.clone();
                                    let weak_up = page_weak.clone();
                                    let weak_dn = page_weak.clone();
                                    let weak_rm = page_weak.clone();
                                    div()
                                        .h(px(46.))
                                        .w_full()
                                        .pb_1p5()
                                        .child(
                                            div()
                                                .size_full()
                                                .px_3()
                                                .rounded(p.layout.btn_radius)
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
                                                                .font_family(MONO_FONT)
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
                                                                    SharedString::from(format!(
                                                                        "ord-up-{i}"
                                                                    )),
                                                                    "arrow-up",
                                                                    cx,
                                                                )
                                                                .on_click(move |_, _, cx| {
                                                                    if let Some(pg) =
                                                                        weak_up.upgrade()
                                                                    {
                                                                        let k = key_up.clone();
                                                                        pg.update(cx, |this, cx| {
                                                                            let _ = iptv_store::move_favorite_item(
                                                                                sel_list_id,
                                                                                &k,
                                                                                -1,
                                                                            );
                                                                            this.refresh_selected_list_channels();
                                                                            crate::ui::app::notify_catalog_changed(cx);
                                                                            cx.notify();
                                                                        });
                                                                    }
                                                                }),
                                                            )
                                                        })
                                                        .when(i + 1 < total, |d| {
                                                            d.child(
                                                                icon_button(
                                                                    SharedString::from(format!(
                                                                        "ord-dn-{i}"
                                                                    )),
                                                                    "arrow-down",
                                                                    cx,
                                                                )
                                                                .on_click(move |_, _, cx| {
                                                                    if let Some(pg) =
                                                                        weak_dn.upgrade()
                                                                    {
                                                                        let k = key_dn.clone();
                                                                        pg.update(cx, |this, cx| {
                                                                            let _ = iptv_store::move_favorite_item(
                                                                                sel_list_id,
                                                                                &k,
                                                                                1,
                                                                            );
                                                                            this.refresh_selected_list_channels();
                                                                            crate::ui::app::notify_catalog_changed(cx);
                                                                            cx.notify();
                                                                        });
                                                                    }
                                                                }),
                                                            )
                                                        })
                                                        .child(
                                                            icon_button(
                                                                SharedString::from(format!(
                                                                    "ord-play-{i}"
                                                                )),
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
                                                                SharedString::from(format!(
                                                                    "ord-rm-{i}"
                                                                )),
                                                                "trash-2",
                                                                cx,
                                                            )
                                                            .on_click(move |_, _, cx| {
                                                                if let Some(pg) = weak_rm.upgrade()
                                                                {
                                                                    let k = key_rm.clone();
                                                                    pg.update(cx, |this, cx| {
                                                                        if let Some(lid) =
                                                                            sel_list_id
                                                                        {
                                                                            let _ = iptv_store::toggle_channel_in_list(
                                                                                lid, &k,
                                                                            );
                                                                        } else {
                                                                            let _ = iptv_store::toggle_favorite(&k);
                                                                        }
                                                                        this.reload(cx);
                                                                        crate::ui::app::notify_catalog_changed(cx);
                                                                    });
                                                                }
                                                            }),
                                                        ),
                                                ),
                                        )
                                })
                                .collect()
                        })
                        .size_full(),
                    )
                    .into_any_element()
            });

        // Right: Channel Custom Name / Number & List Membership Editor
        let editor_panel = div()
            .flex_1()
            .min_w_0()
            .p_4()
            .rounded(p.layout.card_radius)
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
                                        let _ = iptv_store::set_channel_group(&key_reset, None);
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
                        .when(!self.all_groups.is_empty(), |box_g| {
                            let cur_grp = ch.group_name.clone();
                            let key_grp = key_mem.clone();
                            box_g.child(
                                div()
                                    .id("ch-edit-groups")
                                    .max_h(px(74.))
                                    .overflow_y_scroll()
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
                                            .child(t("Group:").to_string()),
                                    )
                                    .children(self.all_groups.iter().enumerate().map(
                                        |(gi, (g, _, _))| {
                                            let is_cur = *g == cur_grp;
                                            let g_target = g.clone();
                                            let k = key_grp.clone();
                                            pill_chip(
                                                SharedString::from(format!("ch-mv-grp-{gi}")),
                                                g.clone(),
                                                is_cur,
                                                cx,
                                                cx.listener(move |this, _, window, cx| {
                                                    if !is_cur {
                                                        let _ = iptv_store::set_channel_group(
                                                            &k,
                                                            Some(&g_target),
                                                        );
                                                        this.reload(cx);
                                                        if let Some(fresh) =
                                                            iptv_store::find_channel_by_key(&k)
                                                        {
                                                            this.select_channel_for_edit(
                                                                fresh, window, cx,
                                                            );
                                                        }
                                                        crate::ui::app::notify_catalog_changed(cx);
                                                        toast(
                                                            cx,
                                                            tf!(
                                                                "Moved to group \"{0}\"",
                                                                g_target
                                                            ),
                                                        );
                                                    }
                                                }),
                                            )
                                        },
                                    )),
                            )
                        })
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
                            .w_full()
                            .flex()
                            .justify_center()
                            .child(
                                div()
                                    .w_full()
                                    .max_w(px(1160.))
                                    .px_6()
                                    .py_5()
                                    .flex()
                                    .gap_4()
                                    .items_start()
                                    .child(lists_panel)
                                    .child(editor_panel),
                            ),
                    ),
            )
    }
}

impl Render for EpgPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = pal(cx);
        let tabs = [
            (EpgTab::Guide, "calendar", "EPG Guide"),
            (EpgTab::Recordings, "circle-dot", "Recordings"),
            (EpgTab::Health, "activity", "Health & Groups"),
            (EpgTab::Organize, "star", "Lists & Channels"),
        ];

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .w_full()
                    .bg(p.surface)
                    .when(p.preset == UiPreset::Glass, |d| d.rounded_t(px(15.)))
                    .when(p.preset == UiPreset::Tiling, |d| d.rounded_t(px(4.5)))
                    .flex()
                    .justify_center()
                    .border_b_1()
                    .border_color(p.border)
                    .child(
                        div()
                            .w_full()
                            .max_w(px(1160.))
                            .px_6()
                            .py_3()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_4()
                            .child(section_title(t("EPG & Channel Manager"), cx))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .p(px(3.))
                                    .rounded(p.layout.btn_radius)
                                    .bg(p.bg)
                                    .border_1()
                                    .border_color(p.border)
                                    .children(tabs.into_iter().map(|(tab, ico, lbl)| {
                                        let active = self.tab == tab;
                                        div()
                                            .id(SharedString::from(format!("epg-tab-{lbl}")))
                                            .px_3()
                                            .py_1()
                                            .rounded(p.layout.btn_radius)
                                            .border_1()
                                            .cursor_pointer()
                                            .flex()
                                            .items_center()
                                            .gap_1p5()
                                            .text_xs()
                                            .font_weight(if active {
                                                FontWeight::SEMIBOLD
                                            } else {
                                                FontWeight::MEDIUM
                                            })
                                            .when(active, |d| {
                                                d.bg(p.accent.opacity(0.15))
                                                    .border_color(p.border_active)
                                                    .text_color(p.accent)
                                            })
                                            .when(!active, |d| {
                                                d.border_color(transparent_black())
                                                    .text_color(p.text2)
                                                    .hover(move |s| {
                                                        s.bg(p.hover).text_color(p.text)
                                                    })
                                            })
                                            .child(icon(ico).size_3p5())
                                            .child(t(lbl).to_string())
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.tab = tab;
                                                cx.notify();
                                            }))
                                    })),
                            ),
                    ),
            )
            .child(match self.tab {
                EpgTab::Guide => div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .w_full()
                            .max_w(px(1160.))
                            .h_full()
                            .min_h_0()
                            .px_6()
                            .py_4()
                            .flex()
                            .flex_col()
                            .child(self.render_guide_tab(cx)),
                    ),
                EpgTab::Recordings => self.render_recordings_tab(cx),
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
    live_url: Option<&str>,
    show_channel_tag: bool,
    cx: &App,
) -> Stateful<Div> {
    let p = pal(cx);
    let live = prog.is_live_at(now_ts);
    let is_past = prog.stop_ts <= now_ts;
    let progress = prog.progress_at(now_ts);
    let time_range = format!(
        "{} – {}",
        format_hm(prog.start_ts),
        format_hm(prog.stop_ts)
    );
    let day_label = format_day(prog.start_ts);

    // Resolve Catch-up URL when this is a past programme on a channel declaring catchup metadata.
    let catchup_target = if is_past {
        watch_channel.as_ref().and_then(|ch| {
            ch.catchup.as_deref()?;
            let live_url = live_url?;
            let url = catchup::build_catchup_url(
                live_url,
                ch.catchup.as_deref(),
                ch.catchup_source.as_deref(),
                prog.start_ts,
                prog.stop_ts,
            )?;
            Some((ch.clone(), prog.title.clone(), url))
        })
    } else {
        None
    };

    let schedule_target = (!is_past).then(|| {
        watch_channel.as_ref().map(|ch| {
            (
                ch.channel_key.clone(),
                ch.name.clone(),
                prog.title.clone(),
                prog.start_ts,
                prog.stop_ts,
            )
        })
    }).flatten();

    let id_str = id.clone();

    div()
        .id(id)
        .p_3()
        .rounded(p.layout.card_radius)
        .bg(if live { p.hover } else { p.surface2 })
        .border_1()
        .border_color(if live { p.border_active } else { p.border })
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
                                .font_family(MONO_FONT)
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
                                    .bg(p.status_rec)
                                    .font_family(MONO_FONT)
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
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .when_some(catchup_target, |d, (ch, title, url)| {
                            d.child(action_btn(
                                SharedString::from(format!("{id_str}-cu")),
                                "history",
                                t("Catch-up"),
                                true,
                                cx,
                                move |_, window, cx| {
                                    crate::player::controller::player(cx).update(cx, |pl, cx| {
                                        pl.play_catchup(ch.clone(), &title, url.clone(), cx);
                                    });
                                    crate::ui::app::go_to(crate::ui::app::Route::Tv, window, cx);
                                },
                            ))
                        })
                        .when_some(schedule_target, |d, (ck, cname, title, s_ts, e_ts)| {
                            d.child(action_btn(
                                SharedString::from(format!("{id_str}-rec")),
                                "circle-dot",
                                t("Schedule"),
                                false,
                                cx,
                                move |_, _, cx| {
                                    match record::add_scheduled_recording(
                                        &ck, &cname, &title, s_ts, e_ts,
                                    ) {
                                        Ok(_) => {
                                            toast(cx, tf!("Scheduled recording: {0}", title));
                                            crate::ui::app::notify_catalog_changed(cx);
                                        }
                                        Err(e) => toast(cx, format!("{e}")),
                                    }
                                },
                            ))
                        })
                        .when(show_channel_tag, |d| {
                            d.when_some(watch_channel.clone(), |d2, ch| {
                                d2.child(action_btn(
                                    SharedString::from(format!("{id_str}-play")),
                                    "play-fill",
                                    t("Watch"),
                                    false,
                                    cx,
                                    move |_, window, cx| {
                                        crate::ui::app::play_channel_with_history(ch.clone(), cx);
                                        crate::ui::app::go_to(
                                            crate::ui::app::Route::Tv,
                                            window,
                                            cx,
                                        );
                                    },
                                ))
                            })
                        }),
                ),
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
        .rounded(p.layout.btn_radius)
        .border_1()
        .cursor_pointer()
        .flex()
        .items_center()
        .gap_1p5()
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .when(primary, |d| {
            d.bg(p.accent)
                .border_color(p.accent)
                .hover(move |s| s.bg(p.accent_secondary).border_color(p.accent_secondary))
                .text_color(white())
        })
        .when(!primary, |d| {
            d.bg(p.surface2)
                .border_color(p.border)
                .text_color(p.text)
                .hover(move |s| s.bg(p.hover).border_color(p.border_strong))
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
        .rounded(p.layout.btn_radius)
        .border_1()
        .border_color(p.border)
        .cursor_pointer()
        .bg(p.surface2)
        .hover(move |s| s.bg(p.hover).border_color(p.border_strong))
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
        .rounded(p.layout.btn_radius)
        .border_1()
        .cursor_pointer()
        .text_xs()
        .when(active, |d| {
            d.bg(p.accent.opacity(0.15))
                .border_color(p.border_active)
                .text_color(p.accent)
                .font_weight(FontWeight::MEDIUM)
        })
        .when(!active, |d| {
            d.bg(p.surface2)
                .border_color(p.border)
                .text_color(p.text2)
                .hover(move |s| {
                    s.bg(p.hover)
                        .border_color(p.border_strong)
                        .text_color(p.text)
                })
        })
        .child(label)
        .on_click(on_click)
}

fn stat_dot_badge(dot_color: impl Into<Hsla>, label: String, cx: &App) -> Div {
    let p = pal(cx);
    div()
        .px_2p5()
        .py_1()
        .rounded(p.layout.btn_radius)
        .bg(p.surface2)
        .border_1()
        .border_color(p.border)
        .flex()
        .items_center()
        .gap_1p5()
        .font_family(MONO_FONT)
        .text_xs()
        .text_color(p.text)
        .child(div().size_2().rounded_full().bg(dot_color.into()))
        .child(label)
}

