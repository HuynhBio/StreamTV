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

        let mut sidebar = Self {
            filter: ChannelFilter::All,
            selected_fav_list: None,
            fav_lists: Vec::new(),
            selected_group: None,
            show_groups: false,
            groups: Vec::new(),
            channels: Arc::new(Vec::new()),
            epg_now: Arc::new(HashMap::new()),
            has_sources: false,
            last_active_key: init_active_key,
            search_input,
            list_scroll: UniformListScrollHandle::new(),
            _subs: subs,
        };
        sidebar.reload(cx);
        sidebar
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        let settings = crate::store::settings_snapshot();
        let q_text = self.search_input.read(cx).value().to_string();
        self.has_sources = !iptv_store::list_sources().is_empty();
        self.groups = iptv_store::list_groups();
        self.fav_lists = iptv_store::list_favorite_lists();
        if let Some(lid) = self.selected_fav_list
            && !self.fav_lists.iter().any(|l| l.id == lid)
        {
            self.selected_fav_list = None;
        }
        if let Some(sel) = &self.selected_group
            && !self.groups.iter().any(|(g, _)| g == sel)
        {
            self.selected_group = None;
        }
        let rows = iptv_store::query_channels(&ChannelQuery {
            search: &q_text,
            group: self.selected_group.as_deref(),
            favorites_only: self.selected_fav_list.is_none()
                && self.filter == ChannelFilter::Favorites,
            favorite_list_id: self.selected_fav_list,
            recent_only: self.selected_fav_list.is_none() && self.filter == ChannelFilter::Recent,
            include_hidden_groups: false,
            hide_dead: settings.hide_dead_channels,
            hide_slow: settings.hide_slow_channels,
        });
        self.channels = Arc::new(rows);
        self.epg_now = Arc::new(epg::current_programmes_map(settings.epg_offset_hours));
        cx.notify();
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

        let filter_tabs = [
            (ChannelFilter::All, "All"),
            (ChannelFilter::Favorites, "Favorites"),
            (ChannelFilter::Recent, "Recent"),
        ];

        div()
            .w(px(330.))
            .flex_none()
            .h_full()
            .bg(p.surface)
            .when(!side_right, |d| d.border_r_1().border_color(p.border))
            .when(side_right, |d| d.border_l_1().border_color(p.border))
            .p_3()
            .flex()
            .flex_col()
            .gap_2p5()
            // Header row: title + count + M3U Manager button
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
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.text)
                                    .child(t("Channel list").to_string()),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .px_2()
                                    .py_0p5()
                                    .rounded_full()
                                    .bg(p.chip)
                                    .text_color(p.text2)
                                    .child(format!("{count}")),
                            ),
                    )
                    .child(
                        div()
                            .id("open-sources-mgr")
                            .flex()
                            .items_center()
                            .gap_1()
                            .px_2p5()
                            .py_1()
                            .rounded_md()
                            .bg(p.chip)
                            .hover(move |s| s.bg(p.hover))
                            .cursor_pointer()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.text)
                            .child(icon("plus").size_3p5().text_color(p.accent))
                            .child(t("Playlists").to_string())
                            .on_click(|_, window, cx| {
                                crate::ui::app::go_to(
                                    crate::ui::app::Route::Sources,
                                    window,
                                    cx,
                                );
                            }),
                    ),
            )
            // Quick search (supports Vietnamese accent-insensitive + channel number)
            .child(Input::new(&search_input))
            // Quick filter segmented control: All / Favorites / Recent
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
                    .children(filter_tabs.into_iter().map(|(f, label)| {
                        let active = self.selected_fav_list.is_none() && self.filter == f;
                        div()
                            .id(SharedString::from(format!("flt-{label}")))
                            .flex_1()
                            .py_1()
                            .rounded_md()
                            .text_center()
                            .text_xs()
                            .font_weight(if active {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::MEDIUM
                            })
                            .cursor_pointer()
                            .when(active, |d| d.bg(p.accent).text_color(white()))
                            .when(!active, |d| {
                                d.text_color(p.text2)
                                    .hover(move |s| s.bg(p.surface).text_color(p.text))
                            })
                            .child(t(label).to_string())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.selected_fav_list = None;
                                this.filter = f;
                                this.reload(cx);
                            }))
                    })),
            )
            // Custom favorite lists strip (when user created any)
            .when(!self.fav_lists.is_empty(), |d| {
                let sel_lid = self.selected_fav_list;
                d.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_1()
                        .children(self.fav_lists.iter().map(|fl| {
                            let lid = fl.id;
                            let active = sel_lid == Some(lid);
                            group_chip(
                                SharedString::from(format!("sb-fl-{lid}")),
                                format!("★ {} ({})", fl.name, fl.item_count),
                                active,
                                cx,
                                cx.listener(move |this, _, _, cx| {
                                    this.selected_fav_list = if this.selected_fav_list == Some(lid)
                                    {
                                        None
                                    } else {
                                        Some(lid)
                                    };
                                    this.reload(cx);
                                }),
                            )
                        })),
                )
            })
            // Compact collapsible group selector (keeps sidebar uncluttered by default)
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
                        .gap_1p5()
                        .child(
                            div()
                                .id("sb-group-toggle")
                                .px_2p5()
                                .py_1p5()
                                .rounded_lg()
                                .bg(p.bg)
                                .border_1()
                                .border_color(if selected.is_some() || open {
                                    p.accent
                                } else {
                                    p.border
                                })
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .hover(move |s| s.bg(p.surface2))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_1p5()
                                        .min_w_0()
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(p.text3)
                                                .flex_none()
                                                .child(t("Group:").to_string()),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(p.text)
                                                .truncate()
                                                .child(group_label),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_1()
                                        .flex_none()
                                        .when(selected.is_some(), |r| {
                                            r.child(
                                                div()
                                                    .id("sb-group-clear")
                                                    .size_5()
                                                    .rounded_full()
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .hover(move |s| s.bg(p.hover))
                                                    .child(icon("x").size_3().text_color(p.text2))
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        cx.stop_propagation();
                                                        this.selected_group = None;
                                                        this.reload(cx);
                                                    })),
                                            )
                                        })
                                        .child(
                                            icon(if open { "chevron-up" } else { "chevron-down" })
                                                .size_3p5()
                                                .text_color(p.text2),
                                        ),
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.show_groups = !this.show_groups;
                                    cx.notify();
                                })),
                        )
                        .when(open, |box_d| {
                            box_d.child(
                                div()
                                    .id("group-chips-strip")
                                    .max_h(px(140.))
                                    .overflow_y_scroll()
                                    .p_2()
                                    .rounded_lg()
                                    .bg(p.bg)
                                    .border_1()
                                    .border_color(p.border)
                                    .flex()
                                    .flex_wrap()
                                    .gap_1()
                                    .child(group_chip(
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
                                    .children(self.groups.iter().enumerate().map(|(i, (g, n))| {
                                        let is_sel = selected.as_deref() == Some(g.as_str());
                                        let g_name = g.clone();
                                        group_chip(
                                            SharedString::from(format!("grp-{i}")),
                                            format!("{g} ({n})"),
                                            is_sel,
                                            cx,
                                            cx.listener(move |this, _, _, cx| {
                                                this.selected_group = Some(g_name.clone());
                                                this.show_groups = false;
                                                this.reload(cx);
                                            }),
                                        )
                                    })),
                            )
                        }),
                )
            })
            // Virtualized channel list or empty state
            .child(if count == 0 {
                let (title, sub) = if !self.has_sources {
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
                    .rounded_xl()
                    .border_1()
                    .border_color(p.border)
                    .p_4()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_2p5()
                    .child(icon("tv").size_8().text_color(p.text3))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.text)
                            .text_center()
                            .child(title.to_string()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(p.text2)
                            .text_center()
                            .child(sub.to_string()),
                    )
                    .when(!self.has_sources, |d| {
                        d.child(
                            div()
                                .id("empty-open-sources")
                                .mt_1()
                                .px_3p5()
                                .py_1p5()
                                .rounded_full()
                                .bg(p.accent)
                                .text_color(white())
                                .text_xs()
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
                            let health_dot = ch.health_status.map(|st| match st {
                                HealthStatus::Ok => rgb(0x22c55e),
                                HealthStatus::Slow => rgb(0xeab308),
                                HealthStatus::Dead => rgb(0xef4444),
                            });

                            div()
                                .id(SharedString::from(format!("ch-row-{}", ch.id)))
                                .h(px(58.))
                                .w_full()
                                .px_2()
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
                                        .flex_1()
                                        .child(
                                            div()
                                                .w(px(30.))
                                                .flex_none()
                                                .flex()
                                                .items_center()
                                                .gap_1()
                                                .when_some(health_dot, |d, col| {
                                                    d.child(
                                                        div()
                                                            .size(px(6.))
                                                            .flex_none()
                                                            .rounded_full()
                                                            .bg(col),
                                                    )
                                                })
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(if is_active {
                                                            p.accent
                                                        } else {
                                                            p.text3
                                                        })
                                                        .font_weight(if is_active {
                                                            FontWeight::BOLD
                                                        } else {
                                                            FontWeight::NORMAL
                                                        })
                                                        .child(format!("{}", ch.number)),
                                                ),
                                        )
                                        .child(channel_logo(ch.logo.as_deref(), &ch.name, p))
                                        .child(
                                            div()
                                                .flex()
                                                .flex_col()
                                                .min_w_0()
                                                .flex_1()
                                                .gap_0p5()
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
                                                                    ch.group_name.clone()
                                                                }),
                                                        ),
                                                )
                                                .when_some(now_prog, |d, pr| {
                                                    let prog = pr.progress_at(now_ts);
                                                    d.child(
                                                        div()
                                                            .h(px(2.))
                                                            .w_full()
                                                            .rounded_full()
                                                            .bg(p.chip)
                                                            .overflow_hidden()
                                                            .child(
                                                                div()
                                                                    .h_full()
                                                                    .w(relative(prog))
                                                                    .bg(p.accent),
                                                            ),
                                                    )
                                                }),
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
                                                    .child(tf!("{0} src", ch.stream_count)),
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
                                        })
                                        .child(
                                            div()
                                                .id(SharedString::from(format!("fav-{}", ch.id)))
                                                .size_6()
                                                .rounded_full()
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .hover(move |s| s.bg(p.hover))
                                                .child(
                                                    icon(if is_fav { "star-fill" } else { "star" })
                                                        .size_3p5()
                                                        .text_color(if is_fav {
                                                            rgb(0xfacc15).into()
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
                                        ),
                                )
                                .on_click(move |_, _, cx| {
                                    let rec = ch_play.clone();
                                    crate::ui::app::play_channel_with_history(rec, cx);
                                })
                        })
                        .collect()
                })
                .track_scroll(&self.list_scroll)
                .size_full();

                let container = div().flex_1().min_h_0().w_full().overflow_hidden().child(list);
                if let Some(cache) = images {
                    container.image_cache(cache).into_any_element()
                } else {
                    container.into_any_element()
                }
            })
    }
}

fn channel_logo(url: Option<&str>, name: &str, p: Pal) -> AnyElement {
    let initial = name
        .chars()
        .find(|c| c.is_alphanumeric())
        .unwrap_or('?')
        .to_uppercase()
        .to_string();
    let fallback_bg = p.chip;
    let fallback_fg = p.text2;
    match url {
        Some(u) if !u.is_empty() => div()
            .size(px(28.))
            .flex_none()
            .rounded_md()
            .overflow_hidden()
            .bg(p.surface2)
            .flex()
            .items_center()
            .justify_center()
            .child(
                img(SharedString::from(u.to_string()))
                    .size(px(26.))
                    .object_fit(ObjectFit::Contain)
                    .with_fallback(move || {
                        div()
                            .size_full()
                            .rounded_md()
                            .bg(fallback_bg)
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(fallback_fg)
                            .child(initial.clone())
                            .into_any_element()
                    }),
            )
            .into_any_element(),
        _ => div()
            .size(px(28.))
            .flex_none()
            .rounded_md()
            .bg(fallback_bg)
            .flex()
            .items_center()
            .justify_center()
            .text_xs()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(fallback_fg)
            .child(initial)
            .into_any_element(),
    }
}

fn group_chip(
    id: impl Into<ElementId>,
    label: String,
    active: bool,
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

