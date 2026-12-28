//! Right-side toggleable EPG schedule drawer inside the main TV view.
//! Automatically tracks the currently playing channel, displays live progress, Catch-up replay,
//! and 1-click scheduled recording without leaving the video player.
use crate::i18n::{t, tf};
use crate::iptv::catchup;
use crate::iptv::epg::{self, EpgProgramme, EpgSourceRecord};
use crate::iptv::record;
use crate::iptv::store::{self as iptv_store, ChannelRecord};
use crate::player::controller::player;
use crate::store;
use crate::ui::pages::epg::format_hm;
use crate::ui::*;
use chrono::{Local, TimeZone, Utc};
use std::time::{Duration, Instant};

const AUTO_FETCH_COOLDOWN: Duration = Duration::from_secs(600);

pub struct TvEpgPanel {
    channel: Option<ChannelRecord>,
    preferred_live_url: Option<String>,
    schedule: Arc<Vec<EpgProgramme>>,
    refreshing: bool,
    last_auto_fetch: Option<Instant>,
    list_state: ListState,
    _sub: Subscription,
    _tick_task: Task<()>,
}

impl TvEpgPanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let pl = player(cx);
        let sub = cx.observe(&pl, |this: &mut Self, pl, cx| {
            let active = pl.read(cx).active_channel.clone();
            let changed = match (&this.channel, &active) {
                (Some(a), Some(b)) => a.channel_key != b.channel_key,
                (None, None) => false,
                _ => true,
            };
            if changed {
                this.channel = active;
                this.reload(cx);
                this.maybe_auto_fetch_epg(cx);
            }
        });
        // Periodically refresh the live indicator & progress bar every 60 seconds
        let _tick_task = cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(std::time::Duration::from_secs(60))
                .await;
            let _ = this.update(cx, |panel, cx| {
                if !panel.schedule.is_empty() {
                    cx.notify();
                }
            });
        });
        let active = pl.read(cx).active_channel.clone();
        let mut panel = Self {
            channel: active,
            preferred_live_url: None,
            schedule: Arc::new(Vec::new()),
            refreshing: false,
            last_auto_fetch: None,
            list_state: ListState::new(0, ListAlignment::Top, px(240.)),
            _sub: sub,
            _tick_task,
        };
        panel.reload(cx);
        panel.maybe_auto_fetch_epg(cx);
        panel
    }

    /// Automatically fetches EPG in the background when the opened channel has no live/upcoming
    /// schedule yet and there are stale/empty enabled EPG sources or un-synced playlist `url-tvg`s.
    fn maybe_auto_fetch_epg(&mut self, cx: &mut Context<Self>) {
        if self.refreshing || self.channel.is_none() {
            return;
        }
        let now_ts = Utc::now().timestamp();
        let missing_schedule =
            self.schedule.is_empty() || epg::live_or_next_index(&self.schedule, now_ts).is_none();
        if !missing_schedule {
            return;
        }
        if self
            .last_auto_fetch
            .is_some_and(|t| t.elapsed() < AUTO_FETCH_COOLDOWN)
        {
            return;
        }
        if !epg::has_auto_fetch_candidates() {
            return;
        }

        self.refreshing = true;
        self.last_auto_fetch = Some(Instant::now());
        cx.notify();

        cx.spawn(async move |this, cx| {
            let (updated, _progs) = blocking(epg::auto_fetch_missing_epg).await;
            let _ = this.update(cx, |panel, cx| {
                panel.refreshing = false;
                panel.reload(cx);
                if updated > 0 {
                    crate::ui::app::notify_catalog_changed(cx);
                }
            });
        })
        .detach();
    }

    /// Scrolls the currently airing (or next upcoming) programme to the top of the schedule list.
    pub fn scroll_to_live(&self) {
        let now_ts = Utc::now().timestamp();
        if let Some(ix) = epg::live_or_next_index(&self.schedule, now_ts) {
            self.list_state.scroll_to(ListOffset {
                item_ix: ix,
                offset_in_item: px(0.),
            });
        } else {
            self.list_state.scroll_to(ListOffset {
                item_ix: 0,
                offset_in_item: px(0.),
            });
        }
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        let offset = store::settings_snapshot().epg_offset_hours;
        self.preferred_live_url = None;
        if let Some(ch) = &self.channel {
            // Re-fetch channel metadata in case custom name/number or catchup changed
            if let Some(fresh) = iptv_store::find_channel_by_key(&ch.channel_key) {
                self.channel = Some(fresh);
            }
            if let Some(ch) = &self.channel {
                let sched = epg::schedule_for_channel(ch.tvg_id.as_deref(), &ch.name, offset);
                self.list_state.reset(sched.len());
                self.schedule = Arc::new(sched);
                if ch.catchup.is_some() {
                    let streams = iptv_store::playable_channel_streams(ch.id);
                    let s_idx =
                        iptv_store::preferred_stream_index(&streams, ch.last_stream_key.as_deref());
                    self.preferred_live_url = streams.get(s_idx).map(|s| s.url.clone());
                }
            }
        } else {
            self.schedule = Arc::new(Vec::new());
            self.list_state.reset(0);
        }
        self.scroll_to_live();
        cx.notify();
    }

    fn refresh_epg(&mut self, cx: &mut Context<Self>) {
        if self.refreshing {
            return;
        }
        let sources: Vec<EpgSourceRecord> = epg::list_epg_sources()
            .into_iter()
            .filter(|s| s.enabled)
            .collect();
        self.refreshing = true;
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
            let _ = this.update(cx, |panel, cx| {
                panel.refreshing = false;
                if ok == 0 && failed == 0 && synced == 0 {
                    toast(cx, t("No EPG sources configured yet"));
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
                panel.reload(cx);
                crate::ui::app::notify_catalog_changed(cx);
            });
        })
        .detach();
    }
}

impl Render for TvEpgPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = pal(cx);
        let now_ts = Utc::now().timestamp();
        let ch_opt = self.channel.clone();
        let vsize = player(cx).read(cx).video_size;
        let images = cx.try_global::<image_cache::Images>().map(|i| i.0.clone());

        let live_or_next = epg::live_or_next_index(&self.schedule, now_ts)
            .and_then(|ix| self.schedule.get(ix))
            .cloned();
        let synopsis = live_or_next
            .as_ref()
            .and_then(|pr| pr.description.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| truncate_chars(s, 155));

        // Most recent past programme eligible for Catch-up replay
        let latest_catchup = ch_opt.as_ref().and_then(|c| {
            c.catchup.as_deref()?;
            let live_url = self.preferred_live_url.as_deref()?;
            let prog = self
                .schedule
                .iter()
                .rev()
                .find(|pr| pr.stop_ts <= now_ts)?;
            let url = catchup::build_catchup_url(
                live_url,
                c.catchup.as_deref(),
                c.catchup_source.as_deref(),
                prog.start_ts,
                prog.stop_ts,
            )?;
            Some((c.clone(), prog.title.clone(), url))
        });

        let is_glass = p.preset == UiPreset::Glass;

        // Concept 5 (Tiling Minimal): stacked EPG & Vim Keybinds pane
        if p.preset == UiPreset::Tiling {
            let live_ix = epg::live_or_next_index(&self.schedule, now_ts);
            let now_prog = live_ix.and_then(|ix| self.schedule.get(ix));
            let next_prog = live_ix.and_then(|ix| self.schedule.get(ix + 1));

            return div()
                .size_full()
                .rounded(px(5.))
                .bg(p.surface)
                .font_family(MONO_FONT)
                .flex()
                .flex_col()
                .child(
                    div()
                        .h(px(28.))
                        .flex_none()
                        .px(px(8.))
                        .border_b_1()
                        .border_color(p.border)
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(px(10.5))
                                .font_weight(FontWeight::BOLD)
                                .text_color(p.accent)
                                .child("EPG & KEYBINDS"),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(2.))
                                .child(
                                    icon_button("epg-panel-refresh", "refresh-cw", cx)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.refresh_epg(cx);
                                        })),
                                )
                                .child(
                                    icon_button("epg-panel-manage", "sliders-horizontal", cx)
                                        .on_click(|_, window, cx| {
                                            crate::ui::app::go_to(
                                                crate::ui::app::Route::Epg,
                                                window,
                                                cx,
                                            );
                                        }),
                                ),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .p(px(8.))
                        .flex()
                        .flex_col()
                        .justify_between()
                        .gap(px(8.))
                        // Current / Next EPG block
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(6.))
                                .when_some(now_prog, |box_d, pr| {
                                    let prog = pr.progress_at(now_ts);
                                    box_d
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .justify_between()
                                                .text_size(px(10.))
                                                .child(
                                                    div()
                                                        .text_color(p.status_live)
                                                        .font_weight(FontWeight::BOLD)
                                                        .child("NOW"),
                                                )
                                                .child(div().text_color(p.text3).child(format!(
                                                    "{}-{}",
                                                    format_hm(pr.start_ts),
                                                    format_hm(pr.stop_ts)
                                                ))),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(11.5))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(p.text)
                                                .truncate()
                                                .child(pr.title.clone()),
                                        )
                                        .child(
                                            div()
                                                .h(px(3.))
                                                .w_full()
                                                .rounded_full()
                                                .bg(p.bg)
                                                .overflow_hidden()
                                                .child(
                                                    div()
                                                        .h_full()
                                                        .w(relative(prog))
                                                        .bg(p.accent),
                                                ),
                                        )
                                })
                                .when(now_prog.is_none(), |box_d| {
                                    box_d.child(
                                        div()
                                            .text_size(px(10.5))
                                            .text_color(p.text3)
                                            .child(t("No EPG schedule available for this channel").to_string()),
                                    )
                                })
                                .when_some(next_prog, |box_d, nx| {
                                    box_d.child(
                                        div()
                                            .text_size(px(10.5))
                                            .text_color(p.text2)
                                            .truncate()
                                            .child(format!(
                                                "NEXT {} {}",
                                                format_hm(nx.start_ts),
                                                nx.title
                                            )),
                                    )
                                }),
                        )
                        // Vim Keybind Cheat Sheet
                        .child(
                            div()
                                .pt(px(6.))
                                .border_t_1()
                                .border_color(p.border)
                                .flex()
                                .flex_col()
                                .gap(px(3.))
                                .text_size(px(10.))
                                .child(tiling_kb_row("j / k", "channel", "Tab", "focus pane", p))
                                .child(tiling_kb_row("/", "filter", "Ctrl+K", "palette", p))
                                .child(tiling_kb_row("Space", "pause", "F / R", "full / rec", p)),
                        ),
                );
        }

        // Concept 4 (Soft Matte / Linear): 205px Horizontal EPG Timeline directly below the video
        if p.preset == UiPreset::Matte {
            let live_ix = epg::live_or_next_index(&self.schedule, now_ts).unwrap_or(0);
            let start_ix = live_ix.saturating_sub(2);
            let visible_slots: Vec<(usize, &EpgProgramme)> = self
                .schedule
                .iter()
                .enumerate()
                .skip(start_ix)
                .take(14)
                .collect();
            let ch_ref = ch_opt.as_ref();
            let live_url = self.preferred_live_url.as_deref();
            let now_hour = (now_ts / 3600) * 3600;
            let time_ticks = [now_hour - 3600, now_hour, now_hour + 3600, now_hour + 7200];

            return div()
                .h(px(205.))
                .w_full()
                .flex_none()
                .bg(p.surface)
                .border_t_1()
                .border_color(p.border)
                .flex()
                .flex_col()
                // Header bar with time ticks & Indigo Live indicator
                .child(
                    div()
                        .h(px(34.))
                        .flex_none()
                        .px(px(12.))
                        .border_b_1()
                        .border_color(p.border)
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(12.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(12.))
                                .min_w_0()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.))
                                        .child(div().w(px(2.)).h(px(12.)).bg(p.accent))
                                        .child(
                                            div()
                                                .text_size(px(11.5))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(p.text)
                                                .child(t("EPG Schedule").to_string()),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(16.))
                                        .font_family(MONO_FONT)
                                        .text_size(px(10.5))
                                        .children(time_ticks.into_iter().enumerate().map(
                                            |(ti, ts)| {
                                                let is_now_tick = ti == 1;
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(4.))
                                                    .text_color(if is_now_tick {
                                                        p.accent
                                                    } else {
                                                        p.text3
                                                    })
                                                    .when(is_now_tick, |d| {
                                                        d.child(
                                                            div()
                                                                .size(px(5.))
                                                                .rounded_full()
                                                                .bg(p.accent),
                                                        )
                                                    })
                                                    .child(format_hm(ts))
                                            },
                                        )),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(4.))
                                .child(
                                    icon_button("epg-panel-refresh", "refresh-cw", cx).on_click(
                                        cx.listener(|this, _, _, cx| this.refresh_epg(cx)),
                                    ),
                                )
                                .child(
                                    icon_button("epg-panel-manage", "sliders-horizontal", cx)
                                        .on_click(|_, window, cx| {
                                            crate::ui::app::go_to(
                                                crate::ui::app::Route::Epg,
                                                window,
                                                cx,
                                            );
                                        }),
                                )
                                .child(icon_button("epg-panel-close", "x", cx).on_click(
                                    |_, _, cx| crate::ui::app::toggle_epg_panel(cx),
                                )),
                        ),
                )
                // Horizontal program cards strip
                .child(if visible_slots.is_empty() {
                    div()
                        .flex_1()
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(10.))
                        .text_size(px(12.))
                        .text_color(p.text3)
                        .child(t("No EPG schedule available for this channel").to_string())
                        .into_any_element()
                } else {
                    div()
                        .id("matte-epg-horiz")
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .overflow_x_scroll()
                        .p(px(10.))
                        .flex()
                        .items_stretch()
                        .gap(px(8.))
                        .children(visible_slots.into_iter().map(|(i, prog)| {
                            let live = prog.is_live_at(now_ts);
                            let is_past = prog.stop_ts <= now_ts;
                            let progress = prog.progress_at(now_ts);
                            let time_range =
                                format!("{} – {}", format_hm(prog.start_ts), format_hm(prog.stop_ts));
                            let sched_target = (!is_past)
                                .then(|| {
                                    ch_ref.map(|c| {
                                        (
                                            c.channel_key.clone(),
                                            c.name.clone(),
                                            prog.title.clone(),
                                            prog.start_ts,
                                            prog.stop_ts,
                                        )
                                    })
                                })
                                .flatten();
                            let catchup_target = if is_past {
                                ch_ref.and_then(|c| {
                                    c.catchup.as_deref()?;
                                    let url = catchup::build_catchup_url(
                                        live_url?,
                                        c.catchup.as_deref(),
                                        c.catchup_source.as_deref(),
                                        prog.start_ts,
                                        prog.stop_ts,
                                    )?;
                                    Some((c.clone(), prog.title.clone(), url))
                                })
                            } else {
                                None
                            };

                            div()
                                .id(SharedString::from(format!("matte-epg-{i}")))
                                .relative()
                                .w(px(230.))
                                .flex_none()
                                .p(px(10.))
                                .rounded(px(6.))
                                .border_1()
                                .when(live, |d| {
                                    d.bg(p.surface2)
                                        .border_color(p.border_active)
                                        // 2px Indigo Live Time Indicator
                                        .child(
                                            div()
                                                .absolute()
                                                .left_0()
                                                .top_0()
                                                .bottom_0()
                                                .w(px(2.))
                                                .bg(p.accent),
                                        )
                                })
                                .when(is_past, |d| {
                                    d.bg(p.bg).border_color(p.border).opacity(0.55)
                                })
                                .when(!live && !is_past, |d| {
                                    d.bg(p.bg)
                                        .border_color(p.border)
                                        .hover(move |s| s.border_color(p.border_strong))
                                })
                                .flex()
                                .flex_col()
                                .justify_between()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap(px(4.))
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .justify_between()
                                                .child(
                                                    div()
                                                        .font_family(MONO_FONT)
                                                        .text_size(px(10.))
                                                        .text_color(if live {
                                                            p.accent
                                                        } else {
                                                            p.text3
                                                        })
                                                        .child(time_range),
                                                )
                                                .when(live, |r| {
                                                    r.child(
                                                        div()
                                                            .font_family(MONO_FONT)
                                                            .text_size(px(9.5))
                                                            .font_weight(FontWeight::BOLD)
                                                            .text_color(p.status_live)
                                                            .child("LIVE"),
                                                    )
                                                }),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(12.))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(if live { white() } else { p.text })
                                                .truncate()
                                                .child(prog.title.clone()),
                                        )
                                        .when_some(prog.description.clone(), |b, desc| {
                                            b.child(
                                                div()
                                                    .text_size(px(11.))
                                                    .text_color(p.text2)
                                                    .child(truncate_chars(desc.trim(), 75)),
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap(px(6.))
                                        .when(live, |b| {
                                            b.child(
                                                div()
                                                    .h(px(3.))
                                                    .w_full()
                                                    .rounded_full()
                                                    .bg(p.bg)
                                                    .overflow_hidden()
                                                    .child(
                                                        div()
                                                            .h_full()
                                                            .w(relative(progress))
                                                            .bg(p.accent),
                                                    ),
                                            )
                                        })
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(6.))
                                                .when_some(catchup_target, |b, (c, title, url)| {
                                                    b.child(
                                                        div()
                                                            .id(SharedString::from(format!(
                                                                "matte-cu-{i}"
                                                            )))
                                                            .px(px(7.))
                                                            .py(px(2.))
                                                            .rounded(px(4.))
                                                            .bg(p.accent.opacity(0.18))
                                                            .text_size(px(10.))
                                                            .text_color(p.accent)
                                                            .cursor_pointer()
                                                            .child(t("Catch-up").to_string())
                                                            .on_click(move |_, _, cx| {
                                                                player(cx).update(cx, |pl, cx| {
                                                                    pl.play_catchup(
                                                                        c.clone(),
                                                                        &title,
                                                                        url.clone(),
                                                                        cx,
                                                                    );
                                                                });
                                                            }),
                                                    )
                                                })
                                                .when_some(
                                                    sched_target,
                                                    |b, (ck, cname, title, s_ts, e_ts)| {
                                                        b.child(
                                                            div()
                                                                .id(SharedString::from(format!(
                                                                    "matte-rec-{i}"
                                                                )))
                                                                .px(px(7.))
                                                                .py(px(2.))
                                                                .rounded(px(4.))
                                                                .bg(p.surface)
                                                                .border_1()
                                                                .border_color(p.border)
                                                                .hover(move |s| s.bg(p.hover))
                                                                .text_size(px(10.))
                                                                .text_color(p.text2)
                                                                .cursor_pointer()
                                                                .child(t("Schedule").to_string())
                                                                .on_click(move |_, _, cx| {
                                                                    match record::add_scheduled_recording(
                                                                        &ck, &cname, &title, s_ts,
                                                                        e_ts,
                                                                    ) {
                                                                        Ok(_) => {
                                                                            toast(
                                                                                cx,
                                                                                tf!(
                                                                                    "Scheduled recording: {0}",
                                                                                    title
                                                                                ),
                                                                            );
                                                                            crate::ui::app::notify_catalog_changed(cx);
                                                                        }
                                                                        Err(e) => {
                                                                            toast(cx, format!("{e}"));
                                                                        }
                                                                    }
                                                                }),
                                                        )
                                                    },
                                                ),
                                        ),
                                )
                        }))
                        .into_any_element()
                });
        }

        // Concept 1 (Obsidian 310px docked) & Concept 2 (Flat Glassmorphism 310px floating 16px rounded)
        let mut drawer = div()
            .w(px(310.))
            .flex_none()
            .h_full()
            .bg(p.surface)
            .when(is_glass, |d| {
                d.rounded(px(16.))
                    .overflow_hidden()
                    .border_1()
                    .border_color(p.border_strong)
                    .shadow_md()
            })
            .when(!is_glass, |d| d.border_l_1().border_color(p.border))
            .flex()
            .flex_col()
            // Top bar: EPG label + utility actions (Refresh, Manage, Jump Live, Close)
            .child(
                div()
                    .h(px(38.))
                    .flex_none()
                    .px(px(12.))
                    .border_b_1()
                    .border_color(p.border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .min_w_0()
                            .child(icon("calendar").size(px(14.)).text_color(p.accent))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.text)
                                    .truncate()
                                    .child(t("EPG Schedule").to_string()),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(2.))
                            .flex_none()
                            .when(live_or_next.is_some(), |r| {
                                r.child(
                                    div()
                                        .id("epg-panel-jump-now")
                                        .h(px(24.))
                                        .px(px(7.))
                                        .rounded(px(6.))
                                        .bg(p.status_live.opacity(0.14))
                                        .border_1()
                                        .border_color(p.status_live.opacity(0.35))
                                        .hover(move |s| s.bg(p.status_live.opacity(0.24)))
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .gap(px(4.))
                                        .font_family(MONO_FONT)
                                        .text_size(px(10.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(p.status_live)
                                        .child(
                                            div()
                                                .size(px(5.))
                                                .rounded_full()
                                                .bg(p.status_live),
                                        )
                                        .child(t("Now").to_string())
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.scroll_to_live();
                                            cx.notify();
                                        })),
                                )
                            })
                            .child(
                                icon_button("epg-panel-refresh", "refresh-cw", cx).on_click(
                                    cx.listener(|this, _, _, cx| this.refresh_epg(cx)),
                                ),
                            )
                            .child(
                                icon_button("epg-panel-manage", "sliders-horizontal", cx)
                                    .on_click(|_, window, cx| {
                                        crate::ui::app::go_to(
                                            crate::ui::app::Route::Epg,
                                            window,
                                            cx,
                                        );
                                    }),
                            )
                            .child(icon_button("epg-panel-close", "x", cx).on_click(
                                |_, _, cx| {
                                    crate::ui::app::toggle_epg_panel(cx);
                                },
                            )),
                    ),
            )
            // Channel Header (14px padding, border_subtle bottom): 40x40 badge, 14px Bold title,
            // Category & Resolution metadata, Favorite toggle, 3-line synopsis, 2-col Quick Actions
            .when_some(ch_opt.clone(), |d, ch| {
                let is_fav = ch.favorite;
                let fav_key = ch.channel_key.clone();
                let res_meta = if vsize.0 > 0.0 && vsize.1 > 0.0 {
                    format!("{:.0}p", vsize.1)
                } else if let Some((tag, _)) = crate::ui::pages::tv::detect_quality_badge(&ch.name)
                {
                    tag.to_string()
                } else {
                    String::new()
                };
                let meta_line = if res_meta.is_empty() {
                    format!("#{} · {}", ch.number, ch.group_name)
                } else {
                    format!("#{} · {} · {res_meta}", ch.number, ch.group_name)
                };
                let reminder_target = live_or_next.clone().map(|pr| {
                    (
                        ch.channel_key.clone(),
                        ch.name.clone(),
                        pr.title,
                        pr.start_ts,
                        pr.stop_ts,
                    )
                });
                let catchup_action = latest_catchup.clone();

                d.child(
                    div()
                        .p(px(14.))
                        .border_b_1()
                        .border_color(p.border)
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        // Top identity row
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(10.))
                                .child(drawer_channel_badge(ch.logo.as_deref(), &ch.name, p))
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .min_w_0()
                                        .flex_1()
                                        .gap(px(2.))
                                        .child(
                                            div()
                                                .text_size(px(14.))
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(p.text)
                                                .truncate()
                                                .child(ch.name.clone()),
                                        )
                                        .child(
                                            div()
                                                .font_family(MONO_FONT)
                                                .text_size(px(10.5))
                                                .text_color(p.text3)
                                                .truncate()
                                                .child(meta_line),
                                        ),
                                )
                                .child(
                                    div()
                                        .id("epg-drawer-fav")
                                        .size(px(28.))
                                        .flex_none()
                                        .rounded(px(6.))
                                        .bg(if is_fav {
                                            p.accent_4k.opacity(0.14)
                                        } else {
                                            p.surface2
                                        })
                                        .border_1()
                                        .border_color(if is_fav {
                                            p.accent_4k.opacity(0.45)
                                        } else {
                                            p.border
                                        })
                                        .hover(move |s| {
                                            s.bg(p.hover).border_color(p.border_strong)
                                        })
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(
                                            icon(if is_fav { "star-fill" } else { "star" })
                                                .size(px(14.))
                                                .text_color(if is_fav {
                                                    p.accent_4k
                                                } else {
                                                    p.text3
                                                }),
                                        )
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            let _ = iptv_store::toggle_favorite(&fav_key);
                                            this.reload(cx);
                                            crate::ui::app::notify_catalog_changed(cx);
                                        })),
                                ),
                        )
                        // Program synopsis (12px, text_secondary, clamped ~3 lines)
                        .when_some(synopsis.clone(), |box_d, desc| {
                            box_d.child(
                                div()
                                    .text_size(px(11.5))
                                    .line_height(relative(1.45))
                                    .text_color(p.text2)
                                    .child(desc),
                            )
                        })
                        // 2-column quick action buttons (gap 8px): Reminder (Cyan bell) & Catch-up (Indigo history)
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(
                                    div()
                                        .id("epg-quick-reminder")
                                        .flex_1()
                                        .h(px(30.))
                                        .px(px(10.))
                                        .rounded(px(6.))
                                        .bg(p.surface2)
                                        .border_1()
                                        .border_color(p.border)
                                        .hover(move |s| {
                                            s.bg(p.hover).border_color(p.border_strong)
                                        })
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .gap(px(6.))
                                        .child(icon("bell").size(px(13.)).text_color(p.accent))
                                        .child(
                                            div()
                                                .text_size(px(12.))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(p.text)
                                                .truncate()
                                                .child(t("Reminder").to_string()),
                                        )
                                        .on_click(move |_, _, cx| {
                                            if let Some((ck, cname, title, s_ts, e_ts)) =
                                                reminder_target.clone()
                                            {
                                                match record::add_scheduled_recording(
                                                    &ck, &cname, &title, s_ts, e_ts,
                                                ) {
                                                    Ok(_) => {
                                                        toast(
                                                            cx,
                                                            tf!(
                                                                "Scheduled recording: {0}",
                                                                title
                                                            ),
                                                        );
                                                        crate::ui::app::notify_catalog_changed(cx);
                                                    }
                                                    Err(e) => toast(cx, format!("{e}")),
                                                }
                                            } else {
                                                toast(cx, t("No active programme"));
                                            }
                                        }),
                                )
                                .child(
                                    div()
                                        .id("epg-quick-catchup")
                                        .flex_1()
                                        .h(px(30.))
                                        .px(px(10.))
                                        .rounded(px(6.))
                                        .bg(p.surface2)
                                        .border_1()
                                        .border_color(p.border)
                                        .hover(move |s| {
                                            s.bg(p.hover).border_color(p.border_strong)
                                        })
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .gap(px(6.))
                                        .child(
                                            icon("history")
                                                .size(px(13.))
                                                .text_color(p.accent_secondary),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(12.))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(p.text)
                                                .truncate()
                                                .child(t("Catch-up").to_string()),
                                        )
                                        .on_click(move |_, _, cx| {
                                            if let Some((c, title, url)) = catchup_action.clone() {
                                                player(cx).update(cx, |pl, cx| {
                                                    pl.play_catchup(c, &title, url, cx);
                                                });
                                            } else {
                                                toast(
                                                    cx,
                                                    t("No catch-up available for this channel"),
                                                );
                                            }
                                        }),
                                ),
                        ),
                )
            })
            // Refreshing notice
            .when(self.refreshing, |d| {
                d.child(
                    div()
                        .px(px(12.))
                        .py(px(8.))
                        .bg(p.surface2)
                        .border_b_1()
                        .border_color(p.border)
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .text_size(px(11.5))
                        .text_color(p.text2)
                        .child(spinner(cx))
                        .child(t("Loading EPG…").to_string()),
                )
            })
            // EPG Timeline List (10px padding, 6px vertical gap between program cards)
            .child(if ch_opt.is_none() {
                div()
                    .flex_1()
                    .p_5()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(8.))
                    .child(icon("calendar").size_8().text_color(p.text3))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(p.text2)
                            .text_center()
                            .child(t("Select a channel to view its EPG schedule").to_string()),
                    )
                    .into_any_element()
            } else if self.schedule.is_empty() {
                div()
                    .flex_1()
                    .p_5()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(10.))
                    .child(icon("calendar").size_8().text_color(p.text3))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.text)
                            .text_center()
                            .child(t("No EPG schedule available for this channel").to_string()),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(p.text2)
                            .text_center()
                            .child(
                                t("Refresh EPG or add an XMLTV source that matches this channel's tvg-id or name.")
                                    .to_string(),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .mt_1()
                            .child(
                                div()
                                    .id("epg-empty-refresh")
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
                                    .child(t("Refresh EPG").to_string())
                                    .on_click(cx.listener(|this, _, _, cx| this.refresh_epg(cx))),
                            )
                            .child(
                                div()
                                    .id("epg-empty-manage")
                                    .h(px(28.))
                                    .px(px(12.))
                                    .rounded(px(6.))
                                    .bg(p.surface2)
                                    .border_1()
                                    .border_color(p.border)
                                    .hover(move |s| s.bg(p.hover).border_color(p.border_strong))
                                    .flex()
                                    .items_center()
                                    .text_color(p.text)
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .cursor_pointer()
                                    .child(t("Manage EPG").to_string())
                                    .on_click(|_, window, cx| {
                                        crate::ui::app::go_to(
                                            crate::ui::app::Route::Epg,
                                            window,
                                            cx,
                                        );
                                    }),
                            ),
                    )
                    .into_any_element()
            } else {
                let ch = ch_opt.clone();
                let live_url = self.preferred_live_url.clone();
                let sched = self.schedule.clone();
                let total = sched.len();
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(
                        list(self.list_state.clone(), move |i, _window, cx| {
                            let Some(prog) = sched.get(i) else {
                                return div().into_any_element();
                            };
                            div()
                                .w_full()
                                .px(px(10.))
                                .pt(if i == 0 { px(10.) } else { px(6.) })
                                .pb(if i + 1 == total { px(10.) } else { px(0.) })
                                .child(render_panel_slot(
                                    i,
                                    prog,
                                    now_ts,
                                    ch.as_ref(),
                                    live_url.as_deref(),
                                    cx,
                                ))
                                .into_any_element()
                        })
                        .size_full(),
                    )
                    .into_any_element()
            });

        if let Some(cache) = images {
            drawer = drawer.image_cache(cache);
        }
        drawer
    }
}

fn tiling_kb_row(k1: &'static str, d1: &'static str, k2: &'static str, d2: &'static str, p: Pal) -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(6.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(4.))
                .child(div().text_color(p.accent).child(k1))
                .child(div().text_color(p.text3).child(d1)),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(4.))
                .child(div().text_color(p.accent).child(k2))
                .child(div().text_color(p.text3).child(d2)),
        )
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let out: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{}…", out.trim_end())
    } else {
        out
    }
}

fn drawer_channel_badge(url: Option<&str>, name: &str, p: Pal) -> AnyElement {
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
            .size(px(30.))
            .object_fit(ObjectFit::Contain)
            .with_fallback(move || {
                div()
                    .size_full()
                    .bg(fallback_bg)
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(14.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(fallback_fg)
                    .child(initial.clone())
                    .into_any_element()
            })
            .into_any_element(),
        _ => div()
            .text_size(px(14.))
            .font_weight(FontWeight::BOLD)
            .text_color(fallback_fg)
            .child(initial)
            .into_any_element(),
    };
    div()
        .size(px(40.))
        .flex_none()
        .rounded(px(8.))
        .overflow_hidden()
        .bg(p.bg)
        .border_1()
        .border_color(p.border)
        .flex()
        .items_center()
        .justify_center()
        .child(content)
        .into_any_element()
}

fn render_panel_slot(
    idx: usize,
    prog: &EpgProgramme,
    now_ts: i64,
    ch: Option<&ChannelRecord>,
    live_url: Option<&str>,
    cx: &App,
) -> Stateful<Div> {
    let p = pal(cx);
    let live = prog.is_live_at(now_ts);
    let is_past = prog.stop_ts <= now_ts;
    let progress = prog.progress_at(now_ts);
    let day = Local
        .timestamp_opt(prog.start_ts, 0)
        .single()
        .map(|dt| dt.format("%d/%m").to_string())
        .unwrap_or_default();
    let time_range = format!(
        "{day} {}–{}",
        format_hm(prog.start_ts),
        format_hm(prog.stop_ts)
    );

    let catchup_target = if is_past {
        ch.and_then(|c| {
            c.catchup.as_deref()?;
            let live_url = live_url?;
            let url = catchup::build_catchup_url(
                live_url,
                c.catchup.as_deref(),
                c.catchup_source.as_deref(),
                prog.start_ts,
                prog.stop_ts,
            )?;
            Some((c.clone(), prog.title.clone(), url))
        })
    } else {
        None
    };

    let sched_target = (!is_past)
        .then(|| {
            ch.map(|c| {
                (
                    c.channel_key.clone(),
                    c.name.clone(),
                    prog.title.clone(),
                    prog.start_ts,
                    prog.stop_ts,
                )
            })
        })
        .flatten();

    let rem_mins = live.then_some(((prog.stop_ts - now_ts).max(0) + 59) / 60);

    div()
        .id(SharedString::from(format!("epg-pnl-slot-{idx}")))
        .p(px(10.))
        .rounded(px(8.))
        .border_1()
        .when(live, |d| d.bg(p.surface2).border_color(p.border_active))
        .when(is_past, |d| {
            d.bg(p.bg).border_color(p.border).opacity(0.55)
        })
        .when(!live && !is_past, |d| {
            d.bg(p.bg)
                .border_color(p.border)
                .hover(move |s| s.border_color(p.border_strong).bg(p.surface2.opacity(0.6)))
        })
        .flex()
        .flex_col()
        .gap(px(5.))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(6.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            div()
                                .font_family(MONO_FONT)
                                .text_size(px(10.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(if live { p.accent } else { p.text3 })
                                .child(time_range),
                        )
                        .when(live, |d| {
                            d.child(
                                div()
                                    .px(px(5.))
                                    .py(px(1.))
                                    .rounded(px(4.))
                                    .bg(p.status_live.opacity(0.16))
                                    .border_1()
                                    .border_color(p.status_live.opacity(0.40))
                                    .font_family(MONO_FONT)
                                    .text_size(px(9.5))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(p.status_live)
                                    .child(t("LIVE").to_string()),
                            )
                        })
                        .when_some(rem_mins, |d, mins| {
                            d.child(
                                div()
                                    .font_family(MONO_FONT)
                                    .text_size(px(10.))
                                    .text_color(p.text3)
                                    .child(tf!("{0}m left", mins)),
                            )
                        }),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .when_some(catchup_target, |d, (c, title, url)| {
                            d.child(
                                div()
                                    .id(SharedString::from(format!("pnl-cu-{idx}")))
                                    .px(px(7.))
                                    .py(px(2.))
                                    .rounded(px(5.))
                                    .bg(p.accent_secondary.opacity(0.18))
                                    .border_1()
                                    .border_color(p.accent_secondary.opacity(0.40))
                                    .hover(move |s| s.bg(p.accent_secondary.opacity(0.30)))
                                    .text_color(p.accent_secondary)
                                    .text_size(px(10.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .cursor_pointer()
                                    .child(t("Catch-up").to_string())
                                    .on_click(move |_, _, cx| {
                                        player(cx).update(cx, |pl, cx| {
                                            pl.play_catchup(c.clone(), &title, url.clone(), cx);
                                        });
                                    }),
                            )
                        })
                        .when_some(sched_target, |d, (ck, cname, title, s_ts, e_ts)| {
                            d.child(
                                div()
                                    .id(SharedString::from(format!("pnl-rec-{idx}")))
                                    .px(px(7.))
                                    .py(px(2.))
                                    .rounded(px(5.))
                                    .bg(p.surface2)
                                    .border_1()
                                    .border_color(p.border)
                                    .hover(move |s| {
                                        s.bg(p.hover)
                                            .border_color(p.border_strong)
                                            .text_color(p.text)
                                    })
                                    .text_color(p.text2)
                                    .text_size(px(10.5))
                                    .cursor_pointer()
                                    .child(t("Schedule").to_string())
                                    .on_click(move |_, _, cx| {
                                        match record::add_scheduled_recording(
                                            &ck, &cname, &title, s_ts, e_ts,
                                        ) {
                                            Ok(_) => {
                                                toast(cx, tf!("Scheduled recording: {0}", title));
                                                crate::ui::app::notify_catalog_changed(cx);
                                            }
                                            Err(e) => toast(cx, format!("{e}")),
                                        }
                                    }),
                            )
                        }),
                ),
        )
        .child(
            div()
                .text_size(px(12.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if live { white() } else { p.text })
                .child(prog.title.clone()),
        )
        .when_some(prog.description.clone(), |d, desc| {
            d.child(
                div()
                    .text_size(px(11.5))
                    .line_height(relative(1.45))
                    .text_color(p.text2)
                    .child(truncate_chars(desc.trim(), 140)),
            )
        })
        // 4px inline gradient progress bar on active LIVE program
        .when(live, |d| {
            d.child(
                div()
                    .mt(px(2.))
                    .h(px(4.))
                    .w_full()
                    .rounded_full()
                    .bg(p.bg)
                    .overflow_hidden()
                    .child(div().h_full().w(relative(progress)).bg(linear_gradient(
                        90.,
                        linear_color_stop(p.accent_secondary, 0.),
                        linear_color_stop(p.accent, 1.),
                    ))),
            )
        })
}

