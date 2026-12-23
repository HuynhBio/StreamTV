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
use crate::ui::widgets::*;
use crate::ui::*;
use chrono::{Local, TimeZone, Utc};

pub struct TvEpgPanel {
    channel: Option<ChannelRecord>,
    preferred_live_url: Option<String>,
    schedule: Vec<EpgProgramme>,
    refreshing: bool,
    scroll: ScrollHandle,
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
            schedule: Vec::new(),
            refreshing: false,
            scroll: ScrollHandle::new(),
            _sub: sub,
            _tick_task,
        };
        panel.reload(cx);
        panel
    }

    /// Scrolls the currently airing (or next upcoming) programme to the top of the schedule list.
    pub fn scroll_to_live(&self) {
        let now_ts = Utc::now().timestamp();
        if let Some(ix) = epg::live_or_next_index(&self.schedule, now_ts) {
            self.scroll.scroll_to_top_of_item(ix);
        } else {
            self.scroll.set_offset(point(px(0.), px(0.)));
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
                self.schedule =
                    epg::schedule_for_channel(ch.tvg_id.as_deref(), &ch.name, offset);
                if ch.catchup.is_some() {
                    let streams = iptv_store::playable_channel_streams(ch.id);
                    let s_idx =
                        iptv_store::preferred_stream_index(&streams, ch.last_stream_key.as_deref());
                    self.preferred_live_url = streams.get(s_idx).map(|s| s.url.clone());
                }
            }
        } else {
            self.schedule.clear();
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

        div()
            .w(px(320.))
            .flex_none()
            .h_full()
            .bg(p.surface)
            .border_l_1()
            .border_color(p.border)
            .flex()
            .flex_col()
            // Panel header
            .child(
                div()
                    .px_3()
                    .py_2p5()
                    .border_b_1()
                    .border_color(p.border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .min_w_0()
                            .child(icon("calendar").size_4().text_color(p.accent))
                            .child(
                                div()
                                    .text_sm()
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
                            .gap_0p5()
                            .flex_none()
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
            // Active channel banner + quick "Jump to Live" button
            .when_some(ch_opt.clone(), |d, ch| {
                let has_live = epg::live_or_next_index(&self.schedule, now_ts).is_some();
                d.child(
                    div()
                        .px_3()
                        .py_2()
                        .bg(p.surface2)
                        .border_b_1()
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
                                .gap_0p5()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(p.text)
                                        .truncate()
                                        .child(format!("#{} {}", ch.number, ch.name)),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(p.text2)
                                        .truncate()
                                        .child(ch.group_name),
                                ),
                        )
                        .when(has_live, |row| {
                            row.child(
                                div()
                                    .id("epg-panel-jump-now")
                                    .px_2()
                                    .py_1()
                                    .rounded_md()
                                    .bg(p.chip)
                                    .hover(move |s| s.bg(p.hover))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .flex_none()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(p.text)
                                    .child(div().size(px(6.)).rounded_full().bg(rgb(0xef4444)))
                                    .child(t("Now").to_string())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.scroll_to_live();
                                        cx.notify();
                                    })),
                            )
                        }),
                )
            })
            // Refreshing notice
            .when(self.refreshing, |d| {
                d.child(
                    div()
                        .px_3()
                        .py_2()
                        .bg(p.surface2)
                        .border_b_1()
                        .border_color(p.border)
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_xs()
                        .text_color(p.text2)
                        .child(spinner(cx))
                        .child(t("Loading EPG…").to_string()),
                )
            })
            // Body: schedule list or empty state
            .child(if ch_opt.is_none() {
                div()
                    .flex_1()
                    .p_5()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .child(icon("calendar").size_8().text_color(p.text3))
                    .child(
                        div()
                            .text_xs()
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
                    .gap_2p5()
                    .child(icon("calendar").size_8().text_color(p.text3))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.text)
                            .text_center()
                            .child(t("No EPG schedule available for this channel").to_string()),
                    )
                    .child(
                        div()
                            .text_xs()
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
                            .gap_2()
                            .mt_1()
                            .child(
                                div()
                                    .id("epg-empty-refresh")
                                    .px_3()
                                    .py_1p5()
                                    .rounded_lg()
                                    .bg(p.accent)
                                    .text_color(white())
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .cursor_pointer()
                                    .child(t("Refresh EPG").to_string())
                                    .on_click(cx.listener(|this, _, _, cx| this.refresh_epg(cx))),
                            )
                            .child(
                                div()
                                    .id("epg-empty-manage")
                                    .px_3()
                                    .py_1p5()
                                    .rounded_lg()
                                    .bg(p.chip)
                                    .hover(move |s| s.bg(p.hover))
                                    .text_color(p.text)
                                    .text_xs()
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
                let live_url = self.preferred_live_url.as_deref();
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(
                        page_scroll("tv-epg-panel-scroll", &self.scroll)
                            .flex_col()
                            .pad_bottom(px(10.))
                            .children(self.schedule.iter().enumerate().map(|(i, prog)| {
                                div()
                                    .w_full()
                                    .px_2p5()
                                    .pt_2()
                                    .child(render_panel_slot(
                                        i,
                                        prog,
                                        now_ts,
                                        ch.as_ref(),
                                        live_url,
                                        cx,
                                    ))
                            })),
                    )
                    .into_any_element()
            })
    }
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

    let rem_mins = live.then(|| ((prog.stop_ts - now_ts).max(0) + 59) / 60);

    div()
        .id(SharedString::from(format!("epg-pnl-slot-{idx}")))
        .p_2p5()
        .rounded_lg()
        .bg(if live { p.hover } else { p.surface2 })
        .border_1()
        .border_color(if live { p.accent } else { p.border })
        .when(is_past, |d| d.opacity(0.68))
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_1p5()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(if live { p.accent } else { p.text2 })
                                .child(time_range),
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
                        .when_some(rem_mins, |d, mins| {
                            d.child(
                                div()
                                    .text_xs()
                                    .text_color(p.text2)
                                    .child(tf!("{0}m left", mins)),
                            )
                        }),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .when_some(catchup_target, |d, (c, title, url)| {
                            d.child(
                                div()
                                    .id(SharedString::from(format!("pnl-cu-{idx}")))
                                    .px_2()
                                    .py_0p5()
                                    .rounded_md()
                                    .bg(p.accent)
                                    .text_color(white())
                                    .text_xs()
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
                                    .px_2()
                                    .py_0p5()
                                    .rounded_md()
                                    .bg(p.chip)
                                    .hover(move |s| s.bg(p.hover))
                                    .text_color(p.text2)
                                    .text_xs()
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
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.text)
                .child(prog.title.clone()),
        )
        .when_some(prog.description.clone(), |d, desc| {
            d.child(div().text_xs().text_color(p.text2).child(desc))
        })
        .when(live, |d| {
            d.child(
                div()
                    .h(px(2.5))
                    .w_full()
                    .rounded_full()
                    .bg(p.chip)
                    .overflow_hidden()
                    .child(div().h_full().w(relative(progress)).bg(p.accent)),
            )
        })
}

