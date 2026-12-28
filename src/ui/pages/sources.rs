//! M3U / M3U8 / TXT Playlist Manager: add from URL or local files, toggle enabled/mode,
//! edit name/URL, refresh one or all sources, and delete sources.
use crate::i18n::{t, tf};
use crate::iptv::health::{HealthScanHandle, ImportQualityFilter};
use crate::iptv::iptvorg::{self, IptvOrgCatalog, IptvOrgChannel};
use crate::iptv::loader;
use crate::iptv::merge::SourceMode;
use crate::iptv::store::{self as iptv_store, SourceRecord};
use crate::iptv::xtream;
use crate::ui::widgets::*;
use crate::ui::*;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use std::collections::HashSet;
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq)]
enum SourcesTab {
    Playlists,
    Discover,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AddSourceKind {
    UrlFile,
    Xtream,
}

pub struct SourcesPage {
    tab: SourcesTab,
    add_kind: AddSourceKind,
    sources: Vec<SourceRecord>,
    add_name: Entity<InputState>,
    add_url: Entity<InputState>,
    add_mode: SourceMode,
    import_quality: ImportQualityFilter,
    xtream_server: Entity<InputState>,
    xtream_user: Entity<InputState>,
    xtream_pass: Entity<InputState>,
    xtream_include_vod: bool,
    busy_label: Option<String>,
    import_progress: Option<HealthScanHandle>,
    editing: Option<EditingSource>,
    scroll: ScrollHandle,
    // IPTV-Org discovery state
    iptvorg_catalog: Option<IptvOrgCatalog>,
    iptvorg_loading: bool,
    iptvorg_show_filters: bool,
    iptvorg_search: Entity<InputState>,
    iptvorg_country: Option<String>,
    iptvorg_category: Option<String>,
    iptvorg_nsfw: bool,
    iptvorg_filtered: Arc<Vec<IptvOrgChannel>>,
    iptvorg_saved: Arc<HashSet<String>>,
    iptvorg_scroll: UniformListScrollHandle,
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
        let iptvorg_search = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t("Search IPTV-Org channels (e.g. VTV, BBC, CNN, Sports)…"))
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
        subs.push(cx.subscribe_in(
            &iptvorg_search,
            window,
            |this: &mut Self, _, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    this.rebuild_iptvorg_filtered(cx);
                }
            },
        ));

        let page = Self {
            tab: SourcesTab::Playlists,
            add_kind: AddSourceKind::UrlFile,
            sources: iptv_store::list_sources(),
            add_name,
            add_url,
            add_mode: SourceMode::Merge,
            import_quality: ImportQualityFilter::All,
            xtream_server,
            xtream_user,
            xtream_pass,
            xtream_include_vod: false,
            busy_label: None,
            import_progress: None,
            editing: None,
            scroll: ScrollHandle::new(),
            iptvorg_catalog: None,
            iptvorg_loading: false,
            iptvorg_show_filters: false,
            iptvorg_search,
            iptvorg_country: None,
            iptvorg_category: None,
            iptvorg_nsfw: false,
            iptvorg_filtered: Arc::new(Vec::new()),
            iptvorg_saved: Arc::new(HashSet::new()),
            iptvorg_scroll: UniformListScrollHandle::new(),
            _subs: subs,
        };
        // Load large IPTV-Org JSON cache off the UI thread so opening Sources stays instantaneous.
        cx.spawn(async move |this, cx| {
            let (cached, saved) =
                blocking(|| (iptvorg::load_cached_catalog(), iptvorg::saved_channel_ids())).await;
            let _ = this.update(cx, |page, cx| {
                if page.iptvorg_catalog.is_none() {
                    page.iptvorg_catalog = cached;
                }
                page.iptvorg_saved = Arc::new(saved);
                page.rebuild_iptvorg_filtered(cx);
            });
        })
        .detach();
        page
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.sources = iptv_store::list_sources();
        self.iptvorg_saved = Arc::new(iptvorg::saved_channel_ids());
        cx.notify();
    }

    fn rebuild_iptvorg_filtered(&mut self, cx: &mut Context<Self>) {
        let Some(cat) = &self.iptvorg_catalog else {
            self.iptvorg_filtered = Arc::new(Vec::new());
            cx.notify();
            return;
        };
        let q = self.iptvorg_search.read(cx).value().to_string();
        let rows: Vec<IptvOrgChannel> = iptvorg::filter_channels(
            cat,
            &q,
            self.iptvorg_country.as_deref(),
            self.iptvorg_category.as_deref(),
            self.iptvorg_nsfw,
        )
        .into_iter()
        .cloned()
        .collect();
        self.iptvorg_filtered = Arc::new(rows);
        cx.notify();
    }

    fn fetch_iptvorg_catalog(&mut self, cx: &mut Context<Self>) {
        if self.iptvorg_loading {
            return;
        }
        self.iptvorg_loading = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = blocking(iptvorg::fetch_and_cache_catalog).await;
            let _ = this.update(cx, |page, cx| {
                page.iptvorg_loading = false;
                match res {
                    Ok(cat) => {
                        let count = cat.channels.len();
                        page.iptvorg_catalog = Some(cat);
                        page.rebuild_iptvorg_filtered(cx);
                        toast(cx, tf!("Loaded {0} channels from IPTV-Org", count));
                    }
                    Err(e) => {
                        toast(cx, tf!("IPTV-Org load failed: {0}", e));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn toggle_iptvorg_channel(
        &mut self,
        ch: IptvOrgChannel,
        currently_saved: bool,
        cx: &mut Context<Self>,
    ) {
        let mode = self.add_mode;
        let name = ch.name.clone();
        cx.spawn(async move |this, cx| {
            let res = blocking(move || {
                if currently_saved {
                    iptvorg::remove_channel_from_library(&ch, mode)
                } else {
                    iptvorg::add_channel_to_library(&ch, mode)
                }
            })
            .await;
            let _ = this.update(cx, |page, cx| match res {
                Ok(true) => {
                    let msg = if currently_saved {
                        tf!("Removed {0} from IPTV-Org playlist", name)
                    } else {
                        tf!("Added {0} to IPTV-Org playlist", name)
                    };
                    toast(cx, msg);
                    page.reload(cx);
                    crate::ui::app::notify_catalog_changed(cx);
                }
                Ok(false) => {
                    if !currently_saved {
                        toast(cx, tf!("{0} is already in your IPTV-Org playlist", name));
                    }
                    page.reload(cx);
                }
                Err(e) => {
                    let msg = if currently_saved {
                        tf!("Failed to remove channel: {0}", e)
                    } else {
                        tf!("Failed to add channel: {0}", e)
                    };
                    toast(cx, msg);
                }
            });
        })
        .detach();
    }

    fn begin_import_progress(
        &mut self,
        quality: ImportQualityFilter,
        cx: &mut Context<Self>,
    ) -> Option<HealthScanHandle> {
        if quality == ImportQualityFilter::All {
            self.import_progress = None;
            return None;
        }
        let handle = HealthScanHandle::new(0);
        self.import_progress = Some(handle.clone());
        let h_poll = handle.clone();
        cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(200))
                .await;
            let mut keep_going = false;
            let _ = this.update(cx, |page, cx| {
                if let Some(cur) = &page.import_progress
                    && Arc::ptr_eq(&cur.checked, &h_poll.checked)
                {
                    keep_going = true;
                    cx.notify();
                }
            });
            if !keep_going {
                break;
            }
        })
        .detach();
        Some(handle)
    }

    fn import_iptvorg_bundle(&mut self, url: String, name: String, cx: &mut Context<Self>) {
        if self.busy_label.is_some() {
            return;
        }
        let mode = self.add_mode;
        let quality = self.import_quality;
        let progress = self.begin_import_progress(quality, cx);
        self.busy_label = Some(if quality == ImportQualityFilter::All {
            tf!("Loading {0}…", name)
        } else {
            t("Checking stream quality & importing…").to_string()
        });
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = blocking(move || {
                loader::import_remote_url_filtered(&url, Some(&name), mode, quality, progress)
            })
            .await;
            let _ = this.update(cx, |page, cx| {
                page.busy_label = None;
                page.import_progress = None;
                match res {
                    Ok(summary) => {
                        toast(cx, format_load_toast(&summary));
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
        let quality = self.import_quality;
        let progress = self.begin_import_progress(quality, cx);
        self.busy_label = Some(if quality == ImportQualityFilter::All {
            t("Loading playlist…").to_string()
        } else {
            t("Checking stream quality & importing…").to_string()
        });
        cx.notify();

        cx.spawn(async move |this, cx| {
            let res = blocking(move || {
                let opt_name = (!name_val.is_empty()).then_some(name_val.as_str());
                loader::import_remote_url_filtered(&url, opt_name, mode, quality, progress)
            })
            .await;
            let _ = this.update(cx, |page, cx| {
                page.busy_label = None;
                page.import_progress = None;
                match res {
                    Ok(summary) => {
                        toast(cx, format_load_toast(&summary));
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
        // Mark busy immediately before opening OS file picker to prevent overlapping dialogs.
        self.busy_label = Some(t("Importing local playlists…").to_string());
        cx.notify();
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(t("Import M3U / M3U8 / TXT playlist").into()),
        });
        let mode = self.add_mode;
        let quality = self.import_quality;
        let custom_name = self.add_name.read(cx).value().trim().to_string();
        cx.spawn(async move |this, cx| {
            let paths = rx
                .await
                .ok()
                .and_then(|r| r.ok())
                .flatten()
                .unwrap_or_default();
            if paths.is_empty() {
                let _ = this.update(cx, |page, cx| {
                    page.busy_label = None;
                    cx.notify();
                });
                return;
            }
            let mut progress: Option<HealthScanHandle> = None;
            let _ = this.update(cx, |page, cx| {
                progress = page.begin_import_progress(quality, cx);
                page.busy_label = Some(if quality == ImportQualityFilter::All {
                    t("Importing local playlists…").to_string()
                } else {
                    t("Checking stream quality & importing…").to_string()
                });
                cx.notify();
            });
            let res = blocking(move || -> anyhow::Result<(usize, usize, usize)> {
                let single = paths.len() == 1;
                let mut entries = 0usize;
                let mut filtered = 0usize;
                let mut total = 0usize;
                for p in paths {
                    if progress.as_ref().is_some_and(HealthScanHandle::is_cancelled) {
                        anyhow::bail!("{}", t("Import cancelled"));
                    }
                    let name = if single && !custom_name.is_empty() {
                        Some(custom_name.as_str())
                    } else {
                        None
                    };
                    let s = loader::import_local_file_filtered(
                        &p,
                        name,
                        mode,
                        quality,
                        progress.clone(),
                    )?;
                    entries += s.parsed_entries;
                    filtered += s.filtered_out;
                    total = s.total_channels;
                }
                Ok((entries, filtered, total))
            })
            .await;
            let _ = this.update(cx, |page, cx| {
                page.busy_label = None;
                page.import_progress = None;
                match res {
                    Ok((entries, filtered, total)) => {
                        let msg = if filtered > 0 {
                            tf!(
                                "Imported {0} entries (skipped {1}, {2} channels total)",
                                entries,
                                filtered,
                                total
                            )
                        } else {
                            tf!("Imported {0} entries ({1} channels total)", entries, total)
                        };
                        toast(cx, msg);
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
        let quality = self.import_quality;
        let progress = self.begin_import_progress(quality, cx);
        self.busy_label = Some(if quality == ImportQualityFilter::All {
            t("Connecting to Xtream Codes…").to_string()
        } else {
            t("Checking stream quality & importing…").to_string()
        });
        cx.notify();

        cx.spawn(async move |this, cx| {
            let res = blocking(move || {
                xtream::import_xtream_account_filtered(
                    &server,
                    &user,
                    &pass,
                    None,
                    include_vod,
                    mode,
                    quality,
                    progress,
                )
            })
            .await;
            let _ = this.update(cx, |page, cx| {
                page.busy_label = None;
                page.import_progress = None;
                match res {
                    Ok(sum) => {
                        let epg_note = if sum.epg_registered { " + EPG" } else { "" };
                        let msg = if sum.filtered_out > 0 {
                            tf!(
                                "Xtream {0}: {1} channels total (skipped {2}{3})",
                                sum.source_name,
                                sum.total_channels,
                                sum.filtered_out,
                                epg_note
                            )
                        } else {
                            tf!(
                                "Xtream {0}: {1} live, {2} VOD ({3} channels total{4})",
                                sum.source_name,
                                sum.live_count,
                                sum.vod_count,
                                sum.total_channels,
                                epg_note
                            )
                        };
                        toast(cx, msg);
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
    fn render_discover_tab(&self, cx: &mut Context<Self>) -> Div {
        let p = pal(cx);
        let loading = self.iptvorg_loading;
        let busy = self.busy_label.clone();
        let filtered = self.iptvorg_filtered.clone();
        let saved = self.iptvorg_saved.clone();
        let count = filtered.len();
        let total_catalog = self
            .iptvorg_catalog
            .as_ref()
            .map(|c| c.channels.len())
            .unwrap_or(0);
        let fetched_ts = self
            .iptvorg_catalog
            .as_ref()
            .map(|c| c.fetched_at)
            .unwrap_or(0);
        let countries: Vec<(String, String, usize)> = self
            .iptvorg_catalog
            .as_ref()
            .map(|c| {
                c.countries
                    .iter()
                    .take(24)
                    .map(|x| (x.code.clone(), x.name.clone(), x.channel_count))
                    .collect()
            })
            .unwrap_or_default();
        let categories: Vec<(String, String, usize)> = self
            .iptvorg_catalog
            .as_ref()
            .map(|c| {
                c.categories
                    .iter()
                    .take(20)
                    .map(|x| (x.id.clone(), x.name.clone(), x.channel_count))
                    .collect()
            })
            .unwrap_or_default();

        let sel_country = self.iptvorg_country.clone();
        let sel_category = self.iptvorg_category.clone();
        let include_nsfw = self.iptvorg_nsfw;
        let page_weak = cx.entity().downgrade();

        // Optional 1-click bundle import for the currently filtered country or category
        let bundle_action: Option<(String, String, String)> = if let Some(cc) = &sel_country {
            let cname = countries
                .iter()
                .find(|(code, _, _)| code == cc)
                .map(|(_, n, _)| n.clone())
                .unwrap_or_else(|| cc.clone());
            Some((
                iptvorg::country_m3u_url(cc),
                format!("IPTV-Org ({cname})"),
                tf!("Import all {0} (.m3u)", cname),
            ))
        } else if let Some(cat_id) = &sel_category {
            let cname = categories
                .iter()
                .find(|(id, _, _)| id == cat_id)
                .map(|(_, n, _)| n.clone())
                .unwrap_or_else(|| cat_id.clone());
            Some((
                iptvorg::category_m3u_url(cat_id),
                format!("IPTV-Org ({cname})"),
                tf!("Import all {0} (.m3u)", cname),
            ))
        } else {
            None
        };

        let show_filters = self.iptvorg_show_filters;
        let active_filter_count = usize::from(sel_country.is_some())
            + usize::from(sel_category.is_some())
            + usize::from(include_nsfw);

        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .justify_center()
            .child(
                div()
                    .w_full()
                    .max_w(px(1040.))
                    .h_full()
                    .min_h_0()
                    .px_6()
                    .pt_4()
                    .pb_5()
                    .flex()
                    .flex_col()
                    .gap_3()
                    // Search + filter toggle + bundle import + refresh toolbar
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .flex_wrap()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(260.))
                                    .child(Input::new(&self.iptvorg_search)),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .when(!countries.is_empty() || !categories.is_empty(), |d| {
                                        let lbl = if active_filter_count > 0 {
                                            format!("{} ({active_filter_count})", t("Filters"))
                                        } else {
                                            t("Filters").to_string()
                                        };
                                        d.child(
                                            div()
                                                .id("iptvorg-toggle-filters")
                                                .h_8()
                                                .px_3()
                                                .rounded_lg()
                                                .cursor_pointer()
                                                .flex()
                                                .items_center()
                                                .gap_1p5()
                                                .text_xs()
                                                .font_weight(FontWeight::MEDIUM)
                                                .when(show_filters || active_filter_count > 0, |el| {
                                                    el.bg(p.hover)
                                                        .text_color(p.text)
                                                        .border_1()
                                                        .border_color(p.accent)
                                                })
                                                .when(!show_filters && active_filter_count == 0, |el| {
                                                    el.bg(p.surface)
                                                        .text_color(p.text2)
                                                        .border_1()
                                                        .border_color(p.border)
                                                        .hover(move |s| s.bg(p.hover).text_color(p.text))
                                                })
                                                .child(
                                                    icon("sliders-horizontal")
                                                        .size_3p5()
                                                        .text_color(if active_filter_count > 0 {
                                                            p.accent
                                                        } else {
                                                            p.text2
                                                        }),
                                                )
                                                .child(lbl)
                                                .child(
                                                    icon(if show_filters {
                                                        "chevron-up"
                                                    } else {
                                                        "chevron-down"
                                                    })
                                                    .size_3p5()
                                                    .text_color(p.text2),
                                                )
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.iptvorg_show_filters =
                                                        !this.iptvorg_show_filters;
                                                    cx.notify();
                                                })),
                                        )
                                    })
                                    .when(active_filter_count > 0, |d| {
                                        d.child(
                                            div()
                                                .id("iptvorg-clear-filters")
                                                .h_8()
                                                .px_2p5()
                                                .rounded_lg()
                                                .bg(p.chip)
                                                .hover(move |s| s.bg(p.hover))
                                                .cursor_pointer()
                                                .flex()
                                                .items_center()
                                                .gap_1()
                                                .text_xs()
                                                .text_color(p.text2)
                                                .child(icon("x").size_3().text_color(p.text2))
                                                .child(t("Clear filters").to_string())
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.iptvorg_country = None;
                                                    this.iptvorg_category = None;
                                                    this.iptvorg_nsfw = false;
                                                    this.rebuild_iptvorg_filtered(cx);
                                                })),
                                        )
                                    })
                                    .when_some(bundle_action, |d, (url, name, btn_lbl)| {
                                        d.child(
                                            div()
                                                .id("iptvorg-import-bundle")
                                                .h_8()
                                                .px_3()
                                                .rounded_lg()
                                                .bg(p.chip)
                                                .hover(move |s| s.bg(p.hover))
                                                .cursor_pointer()
                                                .flex()
                                                .items_center()
                                                .gap_1p5()
                                                .text_xs()
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(p.text)
                                                .child(icon("plus").size_3p5().text_color(p.accent))
                                                .child(btn_lbl)
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.import_iptvorg_bundle(
                                                        url.clone(),
                                                        name.clone(),
                                                        cx,
                                                    );
                                                })),
                                        )
                                    })
                                    .child(
                                        div()
                                            .id("iptvorg-refresh-cat")
                                            .h_8()
                                            .px_3()
                                            .rounded_lg()
                                            .bg(p.accent)
                                            .text_color(white())
                                            .cursor_pointer()
                                            .flex()
                                            .items_center()
                                            .gap_1p5()
                                            .text_xs()
                                            .font_weight(FontWeight::MEDIUM)
                                            .child(icon("refresh-cw").size_3p5().text_color(white()))
                                            .child(
                                                t(if self.iptvorg_catalog.is_some() {
                                                    "Refresh catalog"
                                                } else {
                                                    "Load catalog"
                                                })
                                                .to_string(),
                                            )
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.fetch_iptvorg_catalog(cx);
                                            })),
                                    ),
                            ),
                    )
                    // Status / loading notice (with live quality probe progress & Cancel)
                    .when(loading || busy.is_some(), |d| {
                        let prog = self.import_progress.clone();
                        let msg = if let Some(h) = &prog {
                            let (done, total) = h.progress();
                            if total > 0 {
                                tf!("Checking {0}/{1} channels…", done, total)
                            } else {
                                busy.clone()
                                    .unwrap_or_else(|| t("Downloading IPTV-Org catalog…").to_string())
                            }
                        } else {
                            busy.clone()
                                .unwrap_or_else(|| t("Downloading IPTV-Org catalog…").to_string())
                        };
                        let pct = prog.as_ref().and_then(|h| {
                            let (done, total) = h.progress();
                            (total > 0).then(|| (done as f32 / total as f32).clamp(0.0, 1.0))
                        });
                        d.child(
                            div()
                                .px_3()
                                .py_2()
                                .rounded_lg()
                                .bg(p.surface2)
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
                                                .text_xs()
                                                .text_color(p.text)
                                                .child(spinner(cx))
                                                .child(msg),
                                        )
                                        .when_some(prog.clone(), |row, h| {
                                            row.child(
                                                div()
                                                    .id("io-cancel-import")
                                                    .px_2p5()
                                                    .py_0p5()
                                                    .rounded_md()
                                                    .bg(p.chip)
                                                    .hover(move |s| s.bg(p.hover))
                                                    .cursor_pointer()
                                                    .text_xs()
                                                    .text_color(p.text)
                                                    .child(t("Cancel").to_string())
                                                    .on_click(move |_, _, _| h.cancel()),
                                            )
                                        }),
                                )
                                .when_some(pct, |box_p, frac| {
                                    box_p.child(
                                        div()
                                            .h(px(5.))
                                            .w_full()
                                            .rounded_full()
                                            .bg(p.chip)
                                            .overflow_hidden()
                                            .child(div().h_full().w(relative(frac)).bg(p.accent)),
                                    )
                                }),
                        )
                    })
                    // Collapsible Filter Drawer (Country + Category + NSFW)
                    .when(show_filters && (!countries.is_empty() || !categories.is_empty()), |d| {
                        d.child(
                            div()
                                .p_3()
                                .rounded(p.layout.card_radius)
                                .bg(p.surface)
                                .border_1()
                                .border_color(p.border)
                                .flex()
                                .flex_col()
                                .gap_2p5()
                                .when(!countries.is_empty(), |box_d| {
                                    let countries = Arc::new(countries);
                                    let total_c = countries.len() + 1;
                                    let sel_co = sel_country.clone();
                                    let weak_co = page_weak.clone();
                                    box_d.child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap_1()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(p.text2)
                                                    .child(t("Country:").to_string()),
                                            )
                                            .child(
                                                div()
                                                    .id("iptvorg-countries")
                                                    .h(px(88.))
                                                    .w_full()
                                                    .rounded(px(6.))
                                                    .bg(p.bg)
                                                    .border_1()
                                                    .border_color(p.border)
                                                    .p(px(3.))
                                                    .child(
                                                        uniform_list("iptvorg-countries-list", total_c, move |range, _window, cx| {
                                                            let p = pal(cx);
                                                            range
                                                                .map(|idx| {
                                                                    let weak = weak_co.clone();
                                                                    let (label, active, next_code) = if idx == 0 {
                                                                        (t("All").to_string(), sel_co.is_none(), None)
                                                                    } else {
                                                                        let (code, name, cnt) = &countries[idx - 1];
                                                                        (
                                                                            format!("{name} ({cnt})"),
                                                                            sel_co.as_deref() == Some(code.as_str()),
                                                                            Some(code.clone()),
                                                                        )
                                                                    };
                                                                    div()
                                                                        .h(px(26.))
                                                                        .w_full()
                                                                        .pb(px(2.))
                                                                        .child(
                                                                            div()
                                                                                .id(SharedString::from(format!("io-co-v-{idx}")))
                                                                                .size_full()
                                                                                .px_2()
                                                                                .rounded(px(4.))
                                                                                .cursor_pointer()
                                                                                .flex()
                                                                                .items_center()
                                                                                .text_xs()
                                                                                .when(active, |d| {
                                                                                    d.bg(p.accent.opacity(0.15))
                                                                                        .text_color(p.accent)
                                                                                        .font_weight(FontWeight::MEDIUM)
                                                                                })
                                                                                .when(!active, |d| {
                                                                                    d.text_color(p.text2)
                                                                                        .hover(move |s| s.bg(p.hover).text_color(p.text))
                                                                                })
                                                                                .truncate()
                                                                                .child(label)
                                                                                .on_click(move |_, _, cx| {
                                                                                    if let Some(pg) = weak.upgrade() {
                                                                                        let c = next_code.clone();
                                                                                        pg.update(cx, |this, cx| {
                                                                                            this.iptvorg_country = c;
                                                                                            this.rebuild_iptvorg_filtered(cx);
                                                                                        });
                                                                                    }
                                                                                }),
                                                                        )
                                                                })
                                                                .collect()
                                                        })
                                                        .size_full(),
                                                    ),
                                            ),
                                    )
                                })
                                .when(!categories.is_empty(), |box_d| {
                                    box_d.child(
                                        div()
                                            .id("iptvorg-categories")
                                            .pt_2()
                                            .border_t_1()
                                            .border_color(p.border)
                                            .max_h(px(64.))
                                            .overflow_y_scroll()
                                            .flex()
                                            .flex_wrap()
                                            .items_center()
                                            .gap_1()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(p.text2)
                                                    .mr_1()
                                                    .child(t("Category:").to_string()),
                                            )
                                            .child(filter_pill(
                                                "io-cat-all",
                                                t("All").to_string(),
                                                sel_category.is_none(),
                                                cx,
                                                cx.listener(|this, _, _, cx| {
                                                    this.iptvorg_category = None;
                                                    this.rebuild_iptvorg_filtered(cx);
                                                }),
                                            ))
                                            .children(categories.into_iter().map(
                                                |(id, name, cnt)| {
                                                    let active = sel_category.as_deref()
                                                        == Some(id.as_str());
                                                    let c_id = id.clone();
                                                    filter_pill(
                                                        SharedString::from(format!("io-cat-{id}")),
                                                        format!("{name} ({cnt})"),
                                                        active,
                                                        cx,
                                                        cx.listener(move |this, _, _, cx| {
                                                            this.iptvorg_category =
                                                                Some(c_id.clone());
                                                            this.rebuild_iptvorg_filtered(cx);
                                                        }),
                                                    )
                                                },
                                            )),
                                    )
                                })
                                .child(
                                    div()
                                        .pt_2()
                                        .border_t_1()
                                        .border_color(p.border)
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .child(mode_chip(
                                            "iptvorg-nsfw",
                                            t("Show NSFW"),
                                            include_nsfw,
                                            cx,
                                            cx.listener(|this, _, _, cx| {
                                                this.iptvorg_nsfw = !this.iptvorg_nsfw;
                                                this.rebuild_iptvorg_filtered(cx);
                                            }),
                                        )),
                                ),
                        )
                    })
            // Summary line
            .when(total_catalog > 0, |d| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(p.text2)
                        .child(tf!(
                            "Showing {0} of {1} channels (updated {2})",
                            count,
                            total_catalog,
                            format_timestamp(fetched_ts)
                        )),
                )
            })
            // Virtualized channel results
            .child(if self.iptvorg_catalog.is_none() {
                div()
                    .flex_1()
                    .rounded(p.layout.card_radius)
                    .bg(p.surface)
                    .border_1()
                    .border_color(p.border)
                    .p_8()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_3()
                    .child(icon("tv").size_10().text_color(p.text3))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.text)
                            .child(t("Explore thousands of public IPTV channels from iptv-org.github.io").to_string()),
                    )
                    .child(
                        div()
                            .id("iptvorg-empty-load")
                            .px_4()
                            .py_2()
                            .rounded_full()
                            .bg(p.accent)
                            .text_color(white())
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .cursor_pointer()
                            .child(t("Load catalog").to_string())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.fetch_iptvorg_catalog(cx);
                            })),
                    )
                    .into_any_element()
            } else if count == 0 {
                div()
                    .flex_1()
                    .rounded(p.layout.card_radius)
                    .bg(p.surface)
                    .border_1()
                    .border_color(p.border)
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_sm()
                    .text_color(p.text2)
                    .child(t("No matching channels").to_string())
                    .into_any_element()
            } else {
                let images = cx.try_global::<image_cache::Images>().map(|i| i.0.clone());
                let add_mode_for_prev = self.add_mode;
                let list = uniform_list("iptvorg-list", count, move |range, _window, cx| {
                    let p = pal(cx);
                    range
                        .map(|idx| {
                            let ch = &filtered[idx];
                            let is_saved = saved.contains(&ch.id);
                            let filtered_prev = filtered.clone();
                            let filtered_add = filtered.clone();
                            let weak = page_weak.clone();
                            let quality = ch
                                .streams
                                .iter()
                                .find_map(|s| s.quality.clone());
                            let cats = ch.categories.join(", ");
                            let initial = ch
                                .name
                                .chars()
                                .find(|c| c.is_alphanumeric())
                                .unwrap_or('?')
                                .to_uppercase()
                                .to_string();

                            div()
                                .id(("io-row", idx))
                                .h(px(62.))
                                .w_full()
                                .pb_1p5()
                                .child(
                                    div()
                                        .size_full()
                                        .px_3()
                                        .rounded(p.layout.card_radius)
                                        .bg(p.surface)
                                        .border_1()
                                        .border_color(p.border)
                                        .hover(move |s| s.border_color(p.border_strong))
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap_3()
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap_2p5()
                                                .min_w_0()
                                                .flex_1()
                                                .child(match ch.logo.as_deref() {
                                                    Some(u) if !u.is_empty() => div()
                                                        .size(px(32.))
                                                        .flex_none()
                                                        .rounded_md()
                                                        .overflow_hidden()
                                                        .bg(p.surface2)
                                                        .flex()
                                                        .items_center()
                                                        .justify_center()
                                                        .child(
                                                            img(SharedString::from(u.to_string()))
                                                                .size(px(30.))
                                                                .object_fit(ObjectFit::Contain)
                                                                .with_fallback(move || {
                                                                    div()
                                                                        .size_full()
                                                                        .bg(p.chip)
                                                                        .flex()
                                                                        .items_center()
                                                                        .justify_center()
                                                                        .text_xs()
                                                                        .text_color(p.text2)
                                                                        .child(initial.clone())
                                                                        .into_any_element()
                                                                }),
                                                        )
                                                        .into_any_element(),
                                                    _ => div()
                                                        .size(px(32.))
                                                        .flex_none()
                                                        .rounded_md()
                                                        .bg(p.chip)
                                                        .flex()
                                                        .items_center()
                                                        .justify_center()
                                                        .text_xs()
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(p.text2)
                                                        .child(initial)
                                                        .into_any_element(),
                                                })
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
                                                                .gap_1p5()
                                                                .child(
                                                                    div()
                                                                        .text_sm()
                                                                        .font_weight(FontWeight::SEMIBOLD)
                                                                        .text_color(p.text)
                                                                        .truncate()
                                                                        .child(ch.name.clone()),
                                                                )
                                                                .when(!ch.country.is_empty(), |d| {
                                                                    d.child(
                                                                        div()
                                                                            .px_1p5()
                                                                            .py_0p5()
                                                                            .rounded_sm()
                                                                            .bg(p.chip)
                                                                            .text_xs()
                                                                            .text_color(p.text2)
                                                                            .child(ch.country.clone()),
                                                                    )
                                                                })
                                                                .when_some(quality, |d, q| {
                                                                    d.child(
                                                                        div()
                                                                            .px_1p5()
                                                                            .py_0p5()
                                                                            .rounded_sm()
                                                                            .bg(p.chip)
                                                                            .text_xs()
                                                                            .text_color(p.accent)
                                                                            .child(q),
                                                                    )
                                                                }),
                                                        )
                                                        .child(
                                                            div()
                                                                .text_xs()
                                                                .text_color(p.text3)
                                                                .truncate()
                                                                .child(format!(
                                                                    "{} · {}{}",
                                                                    ch.id,
                                                                    tf!("{0} src", ch.streams.len()),
                                                                    if cats.is_empty() {
                                                                        String::new()
                                                                    } else {
                                                                        format!(" · {cats}")
                                                                    }
                                                                )),
                                                        ),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap_1p5()
                                                .flex_none()
                                                .child(
                                                    div()
                                                        .id(("io-prev", idx))
                                                        .px_2p5()
                                                        .py_1()
                                                        .rounded_md()
                                                        .bg(p.chip)
                                                        .hover(move |s| s.bg(p.hover))
                                                        .cursor_pointer()
                                                        .flex()
                                                        .items_center()
                                                        .gap_1()
                                                        .text_xs()
                                                        .text_color(p.text)
                                                        .child(
                                                            icon("play-fill")
                                                                .size_3()
                                                                .text_color(p.text),
                                                        )
                                                        .child(t("Preview").to_string())
                                                        .on_click(move |_, window, cx| {
                                                            if let Some(ch_preview) =
                                                                filtered_prev.get(idx)
                                                            {
                                                                crate::ui::pip::set_main_display(
                                                                    window, cx,
                                                                );
                                                                crate::ui::preview::open_iptvorg(
                                                                    ch_preview.clone(),
                                                                    add_mode_for_prev,
                                                                    cx,
                                                                );
                                                            }
                                                        }),
                                                )
                                                .child(
                                                    div()
                                                        .id(("io-add", idx))
                                                        .px_2p5()
                                                        .py_1()
                                                        .rounded(px(6.))
                                                        .border_1()
                                                        .cursor_pointer()
                                                        .flex()
                                                        .items_center()
                                                        .gap_1()
                                                        .text_xs()
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .when(is_saved, |d| {
                                                            d.bg(p.status_live.opacity(0.16))
                                                                .border_color(
                                                                    p.status_live.opacity(0.45),
                                                                )
                                                                .text_color(p.status_live)
                                                                .hover(move |s| {
                                                                    s.bg(p.status_rec
                                                                        .opacity(0.18))
                                                                        .border_color(
                                                                            p.status_rec
                                                                                .opacity(0.50),
                                                                        )
                                                                        .text_color(p.status_rec)
                                                                })
                                                        })
                                                        .when(!is_saved, |d| {
                                                            d.bg(p.accent.opacity(0.15))
                                                                .border_color(p.border_active)
                                                                .text_color(p.accent)
                                                                .hover(move |s| {
                                                                    s.bg(p.accent.opacity(0.24))
                                                                })
                                                        })
                                                        .child(
                                                            icon(if is_saved {
                                                                "check"
                                                            } else {
                                                                "plus"
                                                            })
                                                            .size_3()
                                                            .text_color(if is_saved {
                                                                p.status_live
                                                            } else {
                                                                p.accent
                                                            }),
                                                        )
                                                        .child(
                                                            t(if is_saved { "Added" } else { "Add" })
                                                                .to_string(),
                                                        )
                                                        .on_click(move |_, _, cx| {
                                                            if let Some(pg) = weak.upgrade()
                                                                && let Some(c) =
                                                                    filtered_add.get(idx)
                                                            {
                                                                let c = c.clone();
                                                                pg.update(cx, |this, cx| {
                                                                    this.toggle_iptvorg_channel(
                                                                        c, is_saved, cx,
                                                                    );
                                                                });
                                                            }
                                                        }),
                                                ),
                                        ),
                                )
                        })
                        .collect()
                })
                .track_scroll(&self.iptvorg_scroll)
                .size_full();

                let container = div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .child(list);
                if let Some(cache) = images {
                    container.image_cache(cache).into_any_element()
                } else {
                    container.into_any_element()
                }
            }),
        )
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

        let add_kind = self.add_kind;
        let xtream_vod = self.xtream_include_vod;
        let import_quality = self.import_quality;

        let quality_row = div()
            .pt_2()
            .border_t_1()
            .border_color(p.border)
            .flex()
            .items_center()
            .justify_between()
            .flex_wrap()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.text2)
                            .child(t("Import quality:").to_string()),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_0p5()
                            .p_0p5()
                            .rounded_lg()
                            .bg(p.bg)
                            .border_1()
                            .border_color(p.border)
                            .child(mode_chip(
                                "imp-q-all",
                                t("All channels"),
                                import_quality == ImportQualityFilter::All,
                                cx,
                                cx.listener(|this, _, _, cx| {
                                    this.import_quality = ImportQualityFilter::All;
                                    cx.notify();
                                }),
                            ))
                            .child(mode_chip(
                                "imp-q-ok",
                                t("Healthy only"),
                                import_quality == ImportQualityFilter::OkOnly,
                                cx,
                                cx.listener(|this, _, _, cx| {
                                    this.import_quality = ImportQualityFilter::OkOnly;
                                    cx.notify();
                                }),
                            ))
                            .child(mode_chip(
                                "imp-q-ok-slow",
                                t("Skip dead (+ slow)"),
                                import_quality == ImportQualityFilter::OkAndSlow,
                                cx,
                                cx.listener(|this, _, _, cx| {
                                    this.import_quality = ImportQualityFilter::OkAndSlow;
                                    cx.notify();
                                }),
                            )),
                    ),
            )
            .when(import_quality != ImportQualityFilter::All, |d| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(p.text3)
                        .child(
                            t(if import_quality == ImportQualityFilter::OkOnly {
                                "Probes streams and imports only fast working channels"
                            } else {
                                "Probes streams, allows slow channels, skips dead ones"
                            })
                            .to_string(),
                        ),
                )
            });

        // Unified compact "Add source" card with clean URL/File vs Xtream switcher
        let add_card = div()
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
                    .flex_wrap()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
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
                                    .gap_0p5()
                                    .p_0p5()
                                    .rounded_lg()
                                    .bg(p.bg)
                                    .border_1()
                                    .border_color(p.border)
                                    .child(mode_chip(
                                        "add-kind-url",
                                        t("URL / File"),
                                        add_kind == AddSourceKind::UrlFile,
                                        cx,
                                        cx.listener(|this, _, _, cx| {
                                            this.add_kind = AddSourceKind::UrlFile;
                                            cx.notify();
                                        }),
                                    ))
                                    .child(mode_chip(
                                        "add-kind-xtream",
                                        t("Xtream Codes API"),
                                        add_kind == AddSourceKind::Xtream,
                                        cx,
                                        cx.listener(|this, _, _, cx| {
                                            this.add_kind = AddSourceKind::Xtream;
                                            cx.notify();
                                        }),
                                    )),
                            ),
                    )
                    .child(if add_kind == AddSourceKind::UrlFile {
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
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
                            ))
                    } else {
                        div().child(mode_chip(
                            "xtream-toggle-vod",
                            t("Include VOD"),
                            xtream_vod,
                            cx,
                            cx.listener(|this, _, _, cx| {
                                this.xtream_include_vod = !this.xtream_include_vod;
                                cx.notify();
                            }),
                        ))
                    }),
            )
            .when(add_kind == AddSourceKind::UrlFile, |card| {
                card.child(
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
                        .flex_wrap()
                        .gap_2()
                        .child(
                            div()
                                .id("mgr-add-url")
                                .h_8()
                                .px_4()
                                .rounded(p.layout.btn_radius)
                                .bg(p.accent)
                                .hover(move |s| s.bg(p.accent_secondary))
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
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.import_local_files(cx)
                                })),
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
                        .when_some(busy.clone(), |d, msg| {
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
                )
            })
            .when(add_kind == AddSourceKind::Xtream, |card| {
                card.child(
                    div()
                        .text_xs()
                        .text_color(p.text2)
                        .child(
                            t("Sign in with Server URL, Username, and Password to import Live TV, optional VOD, and XMLTV EPG.")
                                .to_string(),
                        ),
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
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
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
                        )
                        .when_some(busy.clone(), |d, msg| {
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
                )
            })
            .child(quality_row)
            .when_some(self.import_progress.clone(), |card, h| {
                let (done, total) = h.progress();
                let pct = if total > 0 {
                    (done as f32 / total as f32).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let label = if total > 0 {
                    format!(
                        "{} ({:.0}%)",
                        tf!("Checking {0}/{1} channels…", done, total),
                        pct * 100.0
                    )
                } else {
                    t("Checking stream quality & importing…").to_string()
                };
                card.child(
                    div()
                        .pt_2()
                        .border_t_1()
                        .border_color(p.border)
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
                                        .text_xs()
                                        .text_color(p.text)
                                        .child(label),
                                )
                                .child(
                                    div()
                                        .id("mgr-cancel-import")
                                        .px_2p5()
                                        .py_0p5()
                                        .rounded_md()
                                        .bg(p.chip)
                                        .hover(move |s| s.bg(p.hover))
                                        .cursor_pointer()
                                        .text_xs()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(p.text)
                                        .child(t("Cancel").to_string())
                                        .on_click(move |_, _, _| h.cancel()),
                                ),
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
            });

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
                    .rounded(p.layout.card_radius)
                    .bg(p.surface)
                    .border_1()
                    .border_color(p.border_active)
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
                                            .rounded(p.layout.btn_radius)
                                            .bg(p.accent)
                                            .hover(move |s| s.bg(p.accent_secondary))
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
                                            .rounded(p.layout.btn_radius)
                                            .bg(p.surface2)
                                            .border_1()
                                            .border_color(p.border)
                                            .hover(move |s| {
                                                s.bg(p.hover).border_color(p.border_strong)
                                            })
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
                .rounded(p.layout.card_radius)
                .bg(p.surface)
                .border_1()
                .border_color(p.border)
                .hover(move |s| s.border_color(p.border_strong))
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
                                        .font_family(MONO_FONT)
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
                                    crate::http::redact_url(&src.location),
                                    format_timestamp(src.updated_at)
                                )),
                        )
                        .when_some(src.last_error.clone(), |d, err| {
                            d.child(
                                div()
                                    .text_xs()
                                    .text_color(p.status_rec)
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
                                .rounded(p.layout.btn_radius)
                                .border_1()
                                .cursor_pointer()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .when(enabled, |d| {
                                    d.bg(p.status_live.opacity(0.16))
                                        .border_color(p.status_live.opacity(0.45))
                                        .text_color(p.status_live)
                                })
                                .when(!enabled, |d| {
                                    d.bg(p.surface2)
                                        .border_color(p.border)
                                        .text_color(p.text2)
                                })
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

        let visible_sources = self
            .sources
            .iter()
            .filter(|s| !hide_dead || s.last_error.is_none())
            .count();

        let playlists_header = div()
            .flex()
            .items_center()
            .justify_between()
            .flex_wrap()
            .gap_2()
            .pt_1()
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.text)
                    .child(tf!("My Playlists ({0})", visible_sources)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .when(failed_count > 0 || hide_dead, |d| {
                        d.child(mode_chip(
                            "mgr-hide-dead-sources",
                            &if hide_dead && failed_count > 0 {
                                tf!("Hide dead channels & sources ({0})", failed_count)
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
                    })
                    .when(!self.sources.is_empty(), |d| {
                        d.child(
                            pill("mgr-refresh-all", Some("refresh-cw"), "Refresh all", cx)
                                .on_click(cx.listener(|this, _, _, cx| this.refresh_all(cx))),
                        )
                    }),
            );

        let tab_bar = div()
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
                    .max_w(px(1040.))
                    .px_6()
                    .py_3()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_4()
                    .child(section_title(t("Playlist Manager").to_string(), cx))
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
                            .child(
                                div()
                                    .id("src-tab-playlists")
                                    .px_3()
                                    .py_1()
                                    .rounded(p.layout.btn_radius)
                                    .border_1()
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .text_xs()
                                    .font_weight(if self.tab == SourcesTab::Playlists {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::MEDIUM
                                    })
                                    .when(self.tab == SourcesTab::Playlists, |d| {
                                        d.bg(p.accent.opacity(0.15))
                                            .border_color(p.border_active)
                                            .text_color(p.accent)
                                    })
                                    .when(self.tab != SourcesTab::Playlists, |d| {
                                        d.border_color(transparent_black())
                                            .text_color(p.text2)
                                            .hover(move |s| s.bg(p.hover).text_color(p.text))
                                    })
                                    .child(icon("list").size_3p5())
                                    .child(t("My Playlists").to_string())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.tab = SourcesTab::Playlists;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                div()
                                    .id("src-tab-discover")
                                    .px_3()
                                    .py_1()
                                    .rounded(p.layout.btn_radius)
                                    .border_1()
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .text_xs()
                                    .font_weight(if self.tab == SourcesTab::Discover {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::MEDIUM
                                    })
                                    .when(self.tab == SourcesTab::Discover, |d| {
                                        d.bg(p.accent.opacity(0.15))
                                            .border_color(p.border_active)
                                            .text_color(p.accent)
                                    })
                                    .when(self.tab != SourcesTab::Discover, |d| {
                                        d.border_color(transparent_black())
                                            .text_color(p.text2)
                                            .hover(move |s| s.bg(p.hover).text_color(p.text))
                                    })
                                    .child(icon("search").size_3p5())
                                    .child(t("Discover IPTV-Org").to_string())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.tab = SourcesTab::Discover;
                                        if this.iptvorg_catalog.is_none() && !this.iptvorg_loading {
                                            this.fetch_iptvorg_catalog(cx);
                                        } else {
                                            cx.notify();
                                        }
                                    })),
                            ),
                    ),
            );

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(tab_bar)
            .child(match self.tab {
                SourcesTab::Discover => self.render_discover_tab(cx).into_any_element(),
                SourcesTab::Playlists => div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(
                        page_scroll("sources-scroll", &self.scroll)
                            .flex_col()
                            .child(
                                div()
                                    .w_full()
                                    .flex()
                                    .justify_center()
                                    .child(
                                        div()
                                            .w_full()
                                            .max_w(px(1040.))
                                            .px_6()
                                            .py_5()
                                            .flex()
                                            .flex_col()
                                            .gap_4()
                                            .child(add_card)
                                            .child(playlists_header)
                                            .children(list_cards),
                                    ),
                            ),
                    )
                    .into_any_element(),
            })
    }
}

fn format_load_toast(summary: &loader::LoadSummary) -> String {
    if summary.filtered_out > 0 {
        tf!(
            "Loaded {0} ({1} entries, skipped {2}, {3} channels)",
            summary.source_name,
            summary.parsed_entries,
            summary.filtered_out,
            summary.total_channels
        )
    } else {
        tf!(
            "Loaded {0} ({1} entries, {2} channels)",
            summary.source_name,
            summary.parsed_entries,
            summary.total_channels
        )
    }
}

fn filter_pill(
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
        .py_0p5()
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
        .rounded(p.layout.btn_radius)
        .border_1()
        .cursor_pointer()
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .when(active, |d| {
            d.bg(p.accent.opacity(0.15))
                .border_color(p.border_active)
                .text_color(p.accent)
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
        .child(label.to_string())
        .on_click(on_click)
}

