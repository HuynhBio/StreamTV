//! Virtualized Viet-SimpleTV style channel sidebar with accent-insensitive search,
//! All/Favorites/Recent filters, group chips, channel logos, and 1-click favorites.
use crate::i18n::{t, tf};
use crate::iptv::epg::{self, EpgProgramme};
use crate::iptv::health::HealthStatus;
use crate::iptv::store::{self as iptv_store, ChannelQuery, ChannelRecord, FavoriteListRecord};
use crate::player::controller::player;
use crate::ui::*;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ChannelFilter {
    #[default]
    All,
    Favorites,
    Recent,
}

pub struct TvSidebar {
    filter: ChannelFilter,
    selected_fav_list: Option<i64>,
    fav_lists: Vec<FavoriteListRecord>,
    selected_group: Option<String>,
    show_groups: bool,
    groups: Vec<(String, usize)>,
    channels: Arc<Vec<ChannelRecord>>,
    epg_now: Arc<HashMap<String, EpgProgramme>>,
    has_sources: bool,
    loading_initial: bool,
    reload_serial: u64,
    last_active_key: Option<String>,
    search_input: Entity<InputState>,
    list_scroll: UniformListScrollHandle,
    _subs: Vec<Subscription>,
}

impl TvSidebar {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t("Search channel or number…"))
        });
        let mut subs = Vec::new();
        subs.push(cx.subscribe_in(
            &search_input,
            window,
            |this: &mut Self, _, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    this.reload(cx);
                }
            },
        ));
        let pl = player(cx);
        let init_active_key = {
            let p = pl.read(cx);
            p.active_channel
                .as_ref()
                .map(|c| c.channel_key.clone())
                .or_else(|| p.current.as_ref().map(|c| c.id.clone()))
        };
        subs.push(cx.observe(&pl, |this: &mut Self, pl, cx| {
            let p = pl.read(cx);
            let next_key = p
                .active_channel
                .as_ref()
                .map(|c| c.channel_key.clone())
                .or_else(|| p.current.as_ref().map(|c| c.id.clone()));
            if next_key != this.last_active_key {
                this.last_active_key = next_key;
                cx.notify();
            }
        }));

        Self {
            filter: ChannelFilter::All,
            selected_fav_list: None,
            fav_lists: Vec::new(),
            selected_group: None,
            show_groups: false,
            groups: Vec::new(),
            channels: Arc::new(Vec::new()),
            epg_now: Arc::new(HashMap::new()),
            has_sources: false,
            loading_initial: true,
            reload_serial: 0,
            last_active_key: init_active_key,
            search_input,
            list_scroll: UniformListScrollHandle::new(),
            _subs: subs,
        }
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.reload_async(cx);
    }

    pub fn reload_async(&mut self, cx: &mut Context<Self>) {
        if !crate::store::is_db_ready() {
            return;
        }
        self.reload_serial = self.reload_serial.wrapping_add(1);
        let serial = self.reload_serial;
        let settings = crate::store::settings_snapshot();
        let q_text = self.search_input.read(cx).value().to_string();
        let filter = self.filter;
        let selected_fav_list = self.selected_fav_list;
        let selected_group = self.selected_group.clone();
        let hide_dead = settings.hide_dead_channels;
        let hide_slow = settings.hide_slow_channels;
        let epg_offset = settings.epg_offset_hours;

        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let has_sources = !iptv_store::list_sources().is_empty();
                    let groups = iptv_store::list_groups();
                    let fav_lists = iptv_store::list_favorite_lists();
                    let valid_fav_list = selected_fav_list
                        .filter(|lid| fav_lists.iter().any(|l| l.id == *lid));
                    let valid_group = selected_group
                        .filter(|sel| groups.iter().any(|(g, _)| g == sel));
                    let rows = iptv_store::query_channels_fast(&ChannelQuery {
                        search: &q_text,
                        group: valid_group.as_deref(),
                        favorites_only: valid_fav_list.is_none()
                            && filter == ChannelFilter::Favorites,
                        favorite_list_id: valid_fav_list,
                        recent_only: valid_fav_list.is_none() && filter == ChannelFilter::Recent,
                        include_hidden_groups: false,
                        hide_dead,
                        hide_slow,
                    });
                    let epg_now = epg::current_programmes_map(epg_offset);
                    (
                        has_sources,
                        groups,
                        fav_lists,
                        valid_fav_list,
                        valid_group,
                        rows,
                        epg_now,
                    )
                })
                .await;
            let _ = this.update(cx, |sb, cx| {
                if sb.reload_serial != serial {
                    return;
                }
                let (has_sources, groups, fav_lists, valid_fav_list, valid_group, rows, epg_now) =
                    result;
                sb.has_sources = has_sources;
                sb.groups = groups;
                sb.fav_lists = fav_lists;
                sb.selected_fav_list = valid_fav_list;
                sb.selected_group = valid_group;
                sb.channels = Arc::new(rows);
                sb.epg_now = Arc::new(epg_now);
                sb.loading_initial = false;
                cx.notify();
            });
        })
        .detach();
    }

    pub fn channels(&self) -> &[ChannelRecord] {
        &self.channels
    }

    pub fn search_focus_handle(&self, cx: &App) -> FocusHandle {
        self.search_input.read(cx).focus_handle(cx)
    }

    pub fn is_search_focused(&self, window: &Window, cx: &App) -> bool {
        self.search_input.read(cx).focus_handle(cx).is_focused(window)
    }

    pub fn scroll_to_channel(&self, channel_key: &str) {
        if let Some(idx) = self
            .channels
            .iter()
            .position(|c| c.channel_key == channel_key)
        {
            self.list_scroll
                .scroll_to_item(idx, ScrollStrategy::Nearest);
        }
    }
}

impl Render for TvSidebar {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = pal(cx);
        let side_right = crate::store::settings_snapshot().sidebar_side == "right";
        let search_input = self.search_input.clone();
        let active_key = player(cx)
            .read(cx)
            .current
            .as_ref()
            .map(|c| c.id.clone());
        let channels = self.channels.clone();
        let epg_now = self.epg_now.clone();
        let now_ts = chrono::Utc::now().timestamp();
        let count = channels.len();
        let sidebar_entity = cx.entity().downgrade();
        let mpv_ok = crate::player::mpv::available();

        let filter_tabs = [
            (ChannelFilter::All, "All"),
            (ChannelFilter::Favorites, "Favorites"),
            (ChannelFilter::Recent, "Recent"),
        ];

        let is_glass = p.preset == UiPreset::Glass;
        let is_matte = p.preset == UiPreset::Matte;
        let is_tiling = p.preset == UiPreset::Tiling;

        div()
            .when(is_tiling, |d| d.size_full().rounded(px(5.)))
            .when(!is_tiling, |d| {
                d.w(p.layout.sidebar_w).flex_none().h_full()
            })
            .bg(p.surface)
            .when(is_glass, |d| {
                d.rounded(px(16.))
                    .overflow_hidden()
                    .border_1()
                    .border_color(p.border_strong)
                    .shadow_md()
            })
            .when(!is_glass && !is_tiling && !side_right, |d| {
                d.border_r_1().border_color(p.border)
            })
            .when(!is_glass && !is_tiling && side_right, |d| {
                d.border_l_1().border_color(p.border)
            })
            .flex()
            .flex_col()
            // Concept 5 (Tiling): compact monospace pane header
            .when(is_tiling, |d| {
                d.child(
                    div()
                        .h(px(28.))
                        .flex_none()
                        .px(px(8.))
                        .border_b_1()
                        .border_color(p.border)
                        .flex()
                        .items_center()
                        .justify_between()
                        .font_family(MONO_FONT)
                        .child(
                            div()
                                .text_size(px(10.5))
                                .font_weight(FontWeight::BOLD)
                                .text_color(p.accent)
                                .child("CHANNELS (j/k)"),
                        )
                        .child(
                            div()
                                .text_size(px(10.))
                                .text_color(p.text3)
                                .child(format!("{count}")),
                        ),
                )
            })
            // Quick Filter Input (8px container padding)
            .child(
                div()
                    .p(px(8.))
                    .border_b_1()
                    .border_color(p.border)
                    .child(
                        div()
                            .rounded(px(6.))
                            .bg(p.bg)
                            .child(Input::new(&search_input)),
                    ),
            )
            // Category Pills Row + Collapsible Group Filter
            .child(
                div()
                    .px(px(8.))
                    .py(px(6.))
                    .border_b_1()
                    .border_color(p.border)
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    // Horizontal category pills (6px gap)
                    .child(
                        div()
                            .id("sb-cat-pills")
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .overflow_x_scroll()
                            .children(filter_tabs.into_iter().map(|(f, label)| {
                                let active = self.selected_fav_list.is_none() && self.filter == f;
                                category_pill(
                                    SharedString::from(format!("flt-{label}")),
                                    t(label).to_string(),
                                    active,
                                    cx,
                                    cx.listener(move |this, _, _, cx| {
                                        this.selected_fav_list = None;
                                        this.filter = f;
                                        this.reload(cx);
                                    }),
                                )
                            }))
                            .children(self.fav_lists.iter().map(|fl| {
                                let lid = fl.id;
                                let active = self.selected_fav_list == Some(lid);
                                category_pill(
                                    SharedString::from(format!("sb-fl-{lid}")),
                                    format!("★ {}", fl.name),
                                    active,
                                    cx,
                                    cx.listener(move |this, _, _, cx| {
                                        this.selected_fav_list =
                                            if this.selected_fav_list == Some(lid) {
                                                None
                                            } else {
                                                Some(lid)
                                            };
                                        this.reload(cx);
                                    }),
                                )
                            })),
                    )
                    // Compact collapsible group selector
                    .when(!self.groups.is_empty(), |d| {
                        let selected = self.selected_group.clone();
                        let open = self.show_groups;
                        let group_label = match &selected {
                            Some(g) => {
                                let cnt = self
                                    .groups
                                    .iter()
                                    .find(|(name, _)| name == g)
                                    .map(|(_, n)| *n)
                                    .unwrap_or(0);
                                format!("{g} ({cnt})")
                            }
                            None => format!("{} ({})", t("All groups"), self.groups.len()),
                        };
                        d.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .id("sb-group-toggle")
                                        .h(px(28.))
                                        .px(px(8.))
                                        .rounded(px(6.))
                                        .bg(p.bg)
                                        .border_1()
                                        .border_color(if selected.is_some() || open {
                                            p.border_active
                                        } else {
                                            p.border
                                        })
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(6.))
                                        .hover(move |s| {
                                            s.bg(p.surface2).border_color(p.border_strong)
                                        })
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(5.))
                                                .min_w_0()
                                                .child(
                                                    div()
                                                        .text_size(px(11.))
                                                        .text_color(p.text3)
                                                        .flex_none()
                                                        .child(t("Group:").to_string()),
                                                )
                                                .child(
                                                    div()
                                                        .text_size(px(11.5))
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(if selected.is_some() {
                                                            p.accent
                                                        } else {
                                                            p.text
                                                        })
                                                        .truncate()
                                                        .child(group_label),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(4.))
                                                .flex_none()
                                                .when(selected.is_some(), |r| {
                                                    r.child(
                                                        div()
                                                            .id("sb-group-clear")
                                                            .size(px(18.))
                                                            .rounded(px(4.))
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .hover(move |s| s.bg(p.hover))
                                                            .child(
                                                                icon("x")
                                                                    .size(px(11.))
                                                                    .text_color(p.text2),
                                                            )
                                                            .on_click(cx.listener(
                                                                |this, _, _, cx| {
                                                                    cx.stop_propagation();
                                                                    this.selected_group = None;
                                                                    this.reload(cx);
                                                                },
                                                            )),
                                                    )
                                                })
                                                .child(
                                                    icon(if open {
                                                        "chevron-up"
                                                    } else {
                                                        "chevron-down"
                                                    })
                                                    .size(px(12.))
                                                    .text_color(p.text3),
                                                ),
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.show_groups = !this.show_groups;
                                            cx.notify();
                                        })),
                                )
                                .when(open, |box_d| {
                                    if self.groups.len() > 24 {
                                        let groups = Arc::new(self.groups.clone());
                                        let total_g = groups.len() + 1;
                                        let sel_g = selected.clone();
                                        let sb_weak = cx.entity().downgrade();
                                        box_d.child(
                                            div()
                                                .id("group-chips-strip")
                                                .h(px(140.))
                                                .w_full()
                                                .p(px(4.))
                                                .rounded(px(6.))
                                                .bg(p.bg)
                                                .border_1()
                                                .border_color(p.border)
                                                .child(
                                                    uniform_list("sb-groups-list", total_g, move |range, _window, cx| {
                                                        let p = pal(cx);
                                                        range
                                                            .map(|idx| {
                                                                let weak = sb_weak.clone();
                                                                let (label, active, next_val) = if idx == 0 {
                                                                    (t("All groups").to_string(), sel_g.is_none(), None)
                                                                } else {
                                                                    let (g, n) = &groups[idx - 1];
                                                                    (
                                                                        format!("{g} ({n})"),
                                                                        sel_g.as_deref() == Some(g.as_str()),
                                                                        Some(g.clone()),
                                                                    )
                                                                };
                                                                div()
                                                                    .h(px(26.))
                                                                    .w_full()
                                                                    .pb(px(2.))
                                                                    .child(
                                                                        div()
                                                                            .id(SharedString::from(format!("grp-v-{idx}")))
                                                                            .size_full()
                                                                            .px(px(8.))
                                                                            .rounded(px(4.))
                                                                            .cursor_pointer()
                                                                            .flex()
                                                                            .items_center()
                                                                            .text_size(px(11.5))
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
                                                                                if let Some(sb) = weak.upgrade() {
                                                                                    let val = next_val.clone();
                                                                                    sb.update(cx, |this, cx| {
                                                                                        this.selected_group = val;
                                                                                        this.show_groups = false;
                                                                                        this.reload(cx);
                                                                                    });
                                                                                }
                                                                            }),
                                                                    )
                                                            })
                                                            .collect()
                                                    })
                                                    .size_full(),
                                                ),
                                        )
                                    } else {
                                        box_d.child(
                                            div()
                                                .id("group-chips-strip")
                                                .max_h(px(140.))
                                                .overflow_y_scroll()
                                                .p(px(6.))
                                                .rounded(px(6.))
                                                .bg(p.bg)
                                                .border_1()
                                                .border_color(p.border)
                                                .flex()
                                                .flex_wrap()
                                                .gap(px(4.))
                                                .child(category_pill(
                                                    "grp-all",
                                                    t("All groups").to_string(),
                                                    selected.is_none(),
                                                    cx,
                                                    cx.listener(|this, _, _, cx| {
                                                        this.selected_group = None;
                                                        this.show_groups = false;
                                                        this.reload(cx);
                                                    }),
                                                ))
                                                .children(self.groups.iter().enumerate().map(
                                                    |(i, (g, n))| {
                                                        let is_sel =
                                                            selected.as_deref() == Some(g.as_str());
                                                        let g_name = g.clone();
                                                        category_pill(
                                                            SharedString::from(format!("grp-{i}")),
                                                            format!("{g} ({n})"),
                                                            is_sel,
                                                            cx,
                                                            cx.listener(move |this, _, _, cx| {
                                                                this.selected_group =
                                                                    Some(g_name.clone());
                                                                this.show_groups = false;
                                                                this.reload(cx);
                                                            }),
                                                        )
                                                    },
                                                )),
                                        )
                                    }
                                }),
                        )
                    }),
            )
            // Virtualized channel list or empty state
            .child(if count == 0 {
                let (title, sub) = if self.loading_initial {
                    (t("Loading…"), "")
                } else if !self.has_sources {
                    (
                        t("No playlists loaded yet"),
                        t("Open Playlists to import local .m3u / .m3u8 / .txt files or add remote URLs."),
                    )
                } else {
                    (
                        t("No matching channels"),
                        t("Try a different search term, group, or filter."),
                    )
                };
                div()
                    .flex_1()
                    .m(px(8.))
                    .rounded(px(8.))
                    .bg(p.bg)
                    .border_1()
                    .border_color(p.border)
                    .p_4()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(10.))
                    .child(icon("tv").size_8().text_color(p.text3))
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.text)
                            .text_center()
                            .child(title.to_string()),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(p.text2)
                            .text_center()
                            .child(sub.to_string()),
                    )
                    .when(!self.loading_initial && !self.has_sources, |d| {
                        d.child(
                            div()
                                .id("empty-open-sources")
                                .mt_1()
                                .h(px(28.))
                                .px(px(12.))
                                .rounded(px(6.))
                                .bg(p.accent.opacity(0.15))
                                .border_1()
                                .border_color(p.border_active)
                                .hover(move |s| s.bg(p.accent.opacity(0.24)))
                                .flex()
                                .items_center()
                                .text_color(p.accent)
                                .text_size(px(12.))
                                .font_weight(FontWeight::MEDIUM)
                                .cursor_pointer()
                                .child(t("Manage playlists").to_string())
                                .on_click(|_, window, cx| {
                                    crate::ui::app::go_to(
                                        crate::ui::app::Route::Sources,
                                        window,
                                        cx,
                                    );
                                }),
                        )
                    })
                    .into_any_element()
            } else {
                let images = cx.try_global::<image_cache::Images>().map(|i| i.0.clone());
                let list = uniform_list("tv-channel-list", count, move |range, _window, cx| {
                    let p = pal(cx);
                    range
                        .map(|idx| {
                            let ch = &channels[idx];
                            let is_active =
                                active_key.as_deref() == Some(ch.channel_key.as_str());
                            let ch_play = ch.clone();
                            let fav_key = ch.channel_key.clone();
                            let is_fav = ch.favorite;
                            let sb_weak = sidebar_entity.clone();
                            let now_prog =
                                epg::lookup_in_map(&epg_now, ch.tvg_id.as_deref(), &ch.name);
                            let health_dot: Option<Hsla> = ch.health_status.map(|st| match st {
                                HealthStatus::Ok => p.status_live,
                                HealthStatus::Slow => p.accent_4k,
                                HealthStatus::Dead => p.status_rec,
                            });
                            let brand_accent = match ch.health_status {
                                Some(HealthStatus::Dead) => p.status_rec,
                                _ => channel_brand_color(&ch.name, &ch.group_name),
                            };
                            let qual_badge = detect_quality_badge(&ch.name);
                            let grp_id = SharedString::from(format!("ch-grp-{}", ch.id));
                            let grp_hover_id = grp_id.clone();

                            if is_tiling {
                                // Concept 5: Tiling Minimal — numbered monospace rows (`01 VTV1 HD`)
                                return div()
                                    .h(px(30.))
                                    .w_full()
                                    .px(px(6.))
                                    .py(px(1.))
                                    .child(
                                        div()
                                            .id(SharedString::from(format!("ch-row-{}", ch.id)))
                                            .size_full()
                                            .px(px(6.))
                                            .rounded(px(4.))
                                            .cursor_pointer()
                                            .font_family(MONO_FONT)
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(6.))
                                            .when(is_active, |d| {
                                                d.bg(p.accent.opacity(0.18))
                                                    .border_l_2()
                                                    .border_color(p.accent)
                                            })
                                            .when(!is_active, |d| {
                                                d.hover(move |s| s.bg(p.hover))
                                            })
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(6.))
                                                    .min_w_0()
                                                    .flex_1()
                                                    .child(
                                                        div()
                                                            .text_size(px(10.5))
                                                            .text_color(if is_active {
                                                                p.accent
                                                            } else {
                                                                p.text3
                                                            })
                                                            .flex_none()
                                                            .child(format!("{:02}", ch.number)),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_size(px(11.5))
                                                            .font_weight(if is_active {
                                                                FontWeight::BOLD
                                                            } else {
                                                                FontWeight::NORMAL
                                                            })
                                                            .text_color(if is_active {
                                                                p.text
                                                            } else {
                                                                p.text2
                                                            })
                                                            .truncate()
                                                            .child(ch.name.clone()),
                                                    ),
                                            )
                                            .when_some(qual_badge, |d, (tag, is_4k)| {
                                                d.child(
                                                    div()
                                                        .text_size(px(9.5))
                                                        .text_color(if is_4k {
                                                            p.accent_4k
                                                        } else {
                                                            p.text3
                                                        })
                                                        .flex_none()
                                                        .child(tag),
                                                )
                                            })
                                            .on_click(move |_, _, cx| {
                                                let rec = ch_play.clone();
                                                crate::ui::app::play_channel_with_history(rec, cx);
                                            }),
                                    );
                            }

                            if is_matte {
                                // Concept 4: Soft Matte / Linear — ultra-dense single-line rows (color dot + name + right res)
                                return div()
                                    .h(px(34.))
                                    .w_full()
                                    .px(px(8.))
                                    .py(px(1.))
                                    .child(
                                        div()
                                            .id(SharedString::from(format!("ch-row-{}", ch.id)))
                                            .group(grp_id)
                                            .size_full()
                                            .px(px(8.))
                                            .rounded(px(6.))
                                            .cursor_pointer()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(8.))
                                            .when(is_active, |d| d.bg(p.surface2))
                                            .when(!is_active, |d| {
                                                d.hover(move |s| s.bg(p.hover))
                                            })
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(8.))
                                                    .min_w_0()
                                                    .flex_1()
                                                    .child(
                                                        div()
                                                            .size(px(6.))
                                                            .flex_none()
                                                            .rounded_full()
                                                            .bg(if is_active {
                                                                p.accent
                                                            } else {
                                                                brand_accent
                                                            }),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_size(px(12.))
                                                            .font_weight(if is_active {
                                                                FontWeight::SEMIBOLD
                                                            } else {
                                                                FontWeight::MEDIUM
                                                            })
                                                            .text_color(if is_active {
                                                                white()
                                                            } else {
                                                                p.text
                                                            })
                                                            .truncate()
                                                            .child(ch.name.clone()),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(4.))
                                                    .flex_none()
                                                    .when_some(qual_badge, |b, (tag, is_4k)| {
                                                        b.child(
                                                            div()
                                                                .font_family(MONO_FONT)
                                                                .text_size(px(9.5))
                                                                .text_color(if is_4k {
                                                                    p.accent_4k
                                                                } else {
                                                                    p.text3
                                                                })
                                                                .child(tag),
                                                        )
                                                    })
                                                    .child(
                                                        div()
                                                            .id(SharedString::from(format!(
                                                                "fav-{}",
                                                                ch.id
                                                            )))
                                                            .size(px(20.))
                                                            .rounded(px(4.))
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .when(!is_fav, |s| {
                                                                s.invisible().group_hover(
                                                                    grp_hover_id,
                                                                    |h| h.visible(),
                                                                )
                                                            })
                                                            .child(
                                                                icon(if is_fav {
                                                                    "star-fill"
                                                                } else {
                                                                    "star"
                                                                })
                                                                .size(px(12.))
                                                                .text_color(if is_fav {
                                                                    p.accent_4k
                                                                } else {
                                                                    p.text3
                                                                }),
                                                            )
                                                            .on_click(move |_, _, cx| {
                                                                cx.stop_propagation();
                                                                let _ =
                                                                    iptv_store::toggle_favorite(
                                                                        &fav_key,
                                                                    );
                                                                if let Some(sb) = sb_weak.upgrade()
                                                                {
                                                                    sb.update(cx, |s, cx| {
                                                                        s.reload(cx);
                                                                    });
                                                                }
                                                            }),
                                                    ),
                                            )
                                            .on_click(move |_, _, cx| {
                                                let rec = ch_play.clone();
                                                crate::ui::app::play_channel_with_history(rec, cx);
                                            }),
                                    );
                            }

                            div()
                                .h(px(64.))
                                .w_full()
                                .px(px(8.))
                                .py(px(2.))
                                .child(
                                    div()
                                        .id(SharedString::from(format!("ch-row-{}", ch.id)))
                                        .group(grp_id)
                                        .relative()
                                        .size_full()
                                        .p(px(8.))
                                        .rounded(p.layout.card_radius)
                                        .border_1()
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .gap(px(10.))
                                        .when(is_active && is_glass, |d| {
                                            d.bg(hsla(0., 0., 1., 0.11))
                                                .border_color(p.border_strong)
                                                .child(
                                                    div()
                                                        .absolute()
                                                        .left_0()
                                                        .top(px(8.))
                                                        .bottom(px(8.))
                                                        .w(px(3.))
                                                        .rounded_full()
                                                        .bg(p.accent),
                                                )
                                        })
                                        .when(is_active && !is_glass, |d| {
                                            d.bg(p.surface2).border_color(p.border_active)
                                        })
                                        .when(!is_active, |d| {
                                            d.border_color(transparent_black())
                                                .hover(move |s| s.bg(p.hover))
                                        })
                                        // 36x36 Logo / Badge with 2.5px vertical left brand bar
                                        .child(channel_logo_badge(
                                            ch.logo.as_deref(),
                                            &ch.name,
                                            brand_accent,
                                            health_dot,
                                            p,
                                        ))
                                        // Middle Info Stack
                                        .child(
                                            div()
                                                .flex()
                                                .flex_col()
                                                .min_w_0()
                                                .flex_1()
                                                .gap(px(2.))
                                                // Row 1: Channel Name + Quality/Type Badge
                                                .child(
                                                    div()
                                                        .flex()
                                                        .items_center()
                                                        .justify_between()
                                                        .gap(px(6.))
                                                        .min_w_0()
                                                        .child(
                                                            div()
                                                                .text_size(px(12.5))
                                                                .font_weight(if is_active {
                                                                    FontWeight::SEMIBOLD
                                                                } else {
                                                                    FontWeight::MEDIUM
                                                                })
                                                                .text_color(if is_active {
                                                                    white()
                                                                } else {
                                                                    p.text
                                                                })
                                                                .truncate()
                                                                .child(ch.name.clone()),
                                                        )
                                                        .child(
                                                            div()
                                                                .flex()
                                                                .items_center()
                                                                .gap(px(4.))
                                                                .flex_none()
                                                                .when_some(
                                                                    qual_badge,
                                                                    |b, (tag, is_4k)| {
                                                                        let col = if is_4k {
                                                                            p.accent_4k
                                                                        } else {
                                                                            p.accent
                                                                        };
                                                                        b.child(
                                                                            div()
                                                                                .px(px(4.))
                                                                                .py(px(1.))
                                                                                .rounded(px(4.))
                                                                                .bg(col.opacity(0.15))
                                                                                .font_family(
                                                                                    MONO_FONT,
                                                                                )
                                                                                .text_size(px(9.5))
                                                                                .font_weight(
                                                                                    FontWeight::MEDIUM,
                                                                                )
                                                                                .text_color(col)
                                                                                .child(tag),
                                                                        )
                                                                    },
                                                                )
                                                                .when(ch.is_drm, |b| {
                                                                    b.child(
                                                                        div()
                                                                            .px(px(4.))
                                                                            .py(px(1.))
                                                                            .rounded(px(4.))
                                                                            .bg(p.status_rec
                                                                                .opacity(0.18))
                                                                            .font_family(MONO_FONT)
                                                                            .text_size(px(9.5))
                                                                            .font_weight(
                                                                                FontWeight::MEDIUM,
                                                                            )
                                                                            .text_color(
                                                                                p.status_rec,
                                                                            )
                                                                            .child("DRM"),
                                                                    )
                                                                })
                                                                .when(ch.is_acestream, |b| {
                                                                    b.child(
                                                                        div()
                                                                            .px(px(4.))
                                                                            .py(px(1.))
                                                                            .rounded(px(4.))
                                                                            .bg(p.accent_secondary
                                                                                .opacity(0.20))
                                                                            .font_family(MONO_FONT)
                                                                            .text_size(px(9.5))
                                                                            .font_weight(
                                                                                FontWeight::MEDIUM,
                                                                            )
                                                                            .text_color(
                                                                                p.accent_secondary,
                                                                            )
                                                                            .child("ACE"),
                                                                    )
                                                                }),
                                                        ),
                                                )
                                                // Row 2: Current Program Title (or #number · group)
                                                .child(
                                                    div()
                                                        .text_size(px(11.))
                                                        .text_color(if now_prog.is_some() {
                                                            p.text2
                                                        } else {
                                                            p.text3
                                                        })
                                                        .truncate()
                                                        .child(
                                                            now_prog
                                                                .map(|pr| pr.title.clone())
                                                                .unwrap_or_else(|| {
                                                                    SharedString::from(
                                                                        if ch.stream_count > 1 {
                                                                            format!(
                                                                                "#{} · {} · {}",
                                                                                ch.number,
                                                                                ch.group_name,
                                                                                tf!(
                                                                                    "{0} src",
                                                                                    ch.stream_count
                                                                                )
                                                                            )
                                                                        } else {
                                                                            format!(
                                                                                "#{} · {}",
                                                                                ch.number,
                                                                                ch.group_name
                                                                            )
                                                                        },
                                                                    )
                                                                }),
                                                        ),
                                                )
                                                // Row 3: Ultra-thin 2px progress bar
                                                .when_some(now_prog, |d, pr| {
                                                    let prog = pr.progress_at(now_ts);
                                                    let fill_col: Hsla = if is_active {
                                                        p.accent
                                                    } else {
                                                        rgb(0x475569).into()
                                                    };
                                                    d.child(
                                                        div()
                                                            .mt(px(2.))
                                                            .h(px(2.))
                                                            .w_full()
                                                            .rounded_full()
                                                            .bg(p.bg)
                                                            .overflow_hidden()
                                                            .child(
                                                                div()
                                                                    .h_full()
                                                                    .w(relative(prog))
                                                                    .bg(fill_col),
                                                            ),
                                                    )
                                                }),
                                        )
                                        // Right-aligned Favorite Star (hidden by default, shown on hover or when favorited)
                                        .child(
                                            div()
                                                .id(SharedString::from(format!("fav-{}", ch.id)))
                                                .size(px(24.))
                                                .flex_none()
                                                .rounded(px(6.))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .when(!is_fav, |s| {
                                                    s.invisible()
                                                        .group_hover(grp_hover_id, |h| h.visible())
                                                })
                                                .hover(move |s| s.bg(p.surface2))
                                                .child(
                                                    icon(if is_fav {
                                                        "star-fill"
                                                    } else {
                                                        "star"
                                                    })
                                                    .size(px(13.))
                                                    .text_color(if is_fav {
                                                        p.accent_4k
                                                    } else {
                                                        p.text3
                                                    }),
                                                )
                                                .on_click(move |_, _, cx| {
                                                    cx.stop_propagation();
                                                    let _ = iptv_store::toggle_favorite(&fav_key);
                                                    if let Some(sb) = sb_weak.upgrade() {
                                                        sb.update(cx, |s, cx| s.reload(cx));
                                                    }
                                                }),
                                        )
                                        .on_click(move |_, _, cx| {
                                            let rec = ch_play.clone();
                                            crate::ui::app::play_channel_with_history(rec, cx);
                                        }),
                                )
                        })
                        .collect()
                })
                .track_scroll(&self.list_scroll)
                .size_full();

                let container = div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .py(px(4.))
                    .overflow_hidden()
                    .child(list);
                if let Some(cache) = images {
                    container.image_cache(cache).into_any_element()
                } else {
                    container.into_any_element()
                }
            })
            // Sidebar Footer (28px height, hidden in Tiling mode where top WM strip handles status)
            .when(!is_tiling, |d| {
                d.child(
                    div()
                        .h(px(28.))
                        .flex_none()
                        .px(px(10.))
                        .when(is_glass, |f| f.rounded_b(px(15.)))
                        .bg(if is_glass { p.surface2 } else { p.bg })
                        .border_t_1()
                        .border_color(p.border)
                        .flex()
                        .items_center()
                        .justify_between()
                        .font_family(MONO_FONT)
                        .text_size(px(10.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.text3)
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .size(px(6.))
                                        .rounded_full()
                                        .bg(if mpv_ok { p.status_live } else { p.status_rec }),
                                )
                                .child(format!("libmpv · v{}", env!("CARGO_PKG_VERSION"))),
                        )
                        .child(format!("{count} ch")),
                )
            })
    }
}

fn channel_brand_color(name: &str, group: &str) -> Hsla {
    const PALETTE: &[u32] = &[
        0x38bdf8, // Cyan
        0x6366f1, // Indigo
        0x10b981, // Emerald
        0xf59e0b, // Amber
        0xa855f7, // Purple
        0xf43f5e, // Rose
        0x0ea5e9, // Sky
        0x14b8a6, // Teal
    ];
    let mut hash: u32 = 2166136261;
    let seed = if !group.is_empty() { group } else { name };
    for b in seed.bytes() {
        hash ^= u32::from(b);
        hash = hash.wrapping_mul(16777619);
    }
    rgb(PALETTE[(hash as usize) % PALETTE.len()]).into()
}

pub(crate) fn detect_quality_badge(name: &str) -> Option<(&'static str, bool)> {
    let upper = name.to_ascii_uppercase();
    if upper.contains("4K") || upper.contains("UHD") || upper.contains("2160") {
        Some(("4K", true))
    } else if upper.contains("FHD") || upper.contains("1080") {
        Some(("FHD", false))
    } else if upper.split(|c: char| !c.is_ascii_alphanumeric()).any(|tok| tok == "HD" || tok == "720P") {
        Some(("HD", false))
    } else {
        None
    }
}

fn channel_logo_badge(
    url: Option<&str>,
    name: &str,
    brand_accent: Hsla,
    health_dot: Option<Hsla>,
    p: Pal,
) -> AnyElement {
    let initial = name
        .chars()
        .find(|c| c.is_alphanumeric())
        .unwrap_or('?')
        .to_uppercase()
        .to_string();
    let fallback_bg = p.bg;
    let fallback_fg = p.text2;
    let content: AnyElement = match url {
        Some(u) if !u.is_empty() => img(SharedString::from(u.to_string()))
            .size(px(26.))
            .object_fit(ObjectFit::Contain)
            .with_fallback(move || {
                div()
                    .size_full()
                    .bg(fallback_bg)
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(fallback_fg)
                    .child(initial.clone())
                    .into_any_element()
            })
            .into_any_element(),
        _ => div()
            .text_size(px(12.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(fallback_fg)
            .child(initial)
            .into_any_element(),
    };

    div()
        .relative()
        .size(px(36.))
        .flex_none()
        .rounded(px(6.))
        .overflow_hidden()
        .bg(p.bg)
        .border_1()
        .border_color(p.border)
        .flex()
        .items_center()
        .justify_center()
        .pl(px(2.))
        .child(
            div()
                .absolute()
                .left_0()
                .top_0()
                .bottom_0()
                .w(px(2.5))
                .bg(brand_accent),
        )
        .child(content)
        .when_some(health_dot, |d, col| {
            d.child(
                div()
                    .absolute()
                    .right(px(2.))
                    .bottom(px(2.))
                    .size(px(5.))
                    .rounded_full()
                    .bg(col),
            )
        })
        .into_any_element()
}

fn category_pill(
    id: impl Into<ElementId>,
    label: String,
    active: bool,
    cx: &App,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let p = pal(cx);
    div()
        .id(id.into())
        .flex_none()
        .px(px(10.))
        .py(px(4.))
        .rounded(p.layout.btn_radius)
        .border_1()
        .cursor_pointer()
        .text_size(px(11.5))
        .font_weight(FontWeight::MEDIUM)
        .when(active, |d| {
            d.bg(p.accent.opacity(0.15))
                .border_color(p.border_active)
                .text_color(p.accent)
        })
        .when(!active, |d| {
            d.bg(if p.preset == UiPreset::Glass {
                p.surface2
            } else {
                p.bg
            })
            .border_color(p.border)
            .text_color(p.text2)
            .hover(move |s| s.bg(p.hover).border_color(p.border_strong).text_color(p.text))
        })
        .child(label)
        .on_click(on_click)
}

