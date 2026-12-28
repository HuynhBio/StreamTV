//! StreamTV Settings page (Appearance, Player, Shortcuts, Network, Data & Portable).
use crate::i18n::{AppLanguage, t, tf};
use crate::player::{aspect, controller as player_ctrl, mpv};
use crate::shortcuts::{self, Action, Category, KeyBind};
use crate::store::{self, Settings};
use crate::ui::widgets::*;
use crate::ui::*;
use gpui_kit::component::color_picker::{ColorPicker, ColorPickerEvent, ColorPickerState};
use gpui_kit::component::input::{Input, InputEvent, InputState};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Appearance,
    Player,
    Shortcuts,
    Network,
    Data,
}

const SECTIONS: &[(Section, &str, &str)] = &[
    (Section::Appearance, "Appearance", "palette"),
    (Section::Player, "Player", "circle-play"),
    (Section::Shortcuts, "Shortcuts", "keyboard"),
    (Section::Network, "Network", "wifi"),
    (Section::Data, "Data & Portable", "hard-drive"),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum ColorSlot {
    Bg,
    Surface,
    Surface2,
    Border,
    Text,
    Accent,
}

impl ColorSlot {
    fn set(self, c: &mut store::CustomColors, val: Option<u32>) {
        match self {
            Self::Bg => c.bg = val,
            Self::Surface => c.surface = val,
            Self::Surface2 => c.surface2 = val,
            Self::Border => c.border = val,
            Self::Text => c.text = val,
            Self::Accent => c.accent = val,
        }
    }

    fn get(self, c: &store::CustomColors) -> Option<u32> {
        match self {
            Self::Bg => c.bg,
            Self::Surface => c.surface,
            Self::Surface2 => c.surface2,
            Self::Border => c.border,
            Self::Text => c.text,
            Self::Accent => c.accent,
        }
    }
}

pub struct SettingsPage {
    section: Section,
    focus: FocusHandle,
    scroll: ScrollHandle,
    recording: Option<Action>,
    color_bg: Entity<InputState>,
    color_surface: Entity<InputState>,
    color_surface2: Entity<InputState>,
    color_border: Entity<InputState>,
    color_text: Entity<InputState>,
    color_accent: Entity<InputState>,
    picker_bg: Entity<ColorPickerState>,
    picker_surface: Entity<ColorPickerState>,
    picker_surface2: Entity<ColorPickerState>,
    picker_border: Entity<ColorPickerState>,
    picker_text: Entity<ColorPickerState>,
    picker_accent: Entity<ColorPickerState>,
    proxy_input: Entity<InputState>,
    udpxy_input: Entity<InputState>,
    acestream_url_input: Entity<InputState>,
    acestream_path_input: Entity<InputState>,
    timeout_input: Entity<InputState>,
    external_input: Entity<InputState>,
    ffmpeg_input: Entity<InputState>,
    rec_template_input: Entity<InputState>,
    detected_players: Vec<crate::external::DetectedPlayer>,
    ffmpeg_found: Option<bool>,
    acestream_found: Option<bool>,
    _subs: Vec<Subscription>,
}

impl SettingsPage {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let s = store::settings_snapshot();

        let make_input = |val: String, ph: &'static str, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| {
                let mut i = InputState::new(window, cx).placeholder(t(ph));
                i.set_value(val, window, cx);
                i
            })
        };

        let make_color_input =
            |val: Option<u32>, window: &mut Window, cx: &mut Context<Self>| {
                cx.new(|cx| {
                    let mut i = InputState::new(window, cx).placeholder("#RRGGBB");
                    if let Some(hex) = val {
                        i.set_value(store::format_hex_color(hex), window, cx);
                    }
                    i
                })
            };

        let cur_pal = pal(cx);
        let make_color_picker = |val: Hsla, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| ColorPickerState::new(window, cx).default_value(val))
        };

        let eff_colors = s.effective_custom_colors();
        let color_bg = make_color_input(eff_colors.bg, window, cx);
        let color_surface = make_color_input(eff_colors.surface, window, cx);
        let color_surface2 = make_color_input(eff_colors.surface2, window, cx);
        let color_border = make_color_input(eff_colors.border, window, cx);
        let color_text = make_color_input(eff_colors.text, window, cx);
        let color_accent = make_color_input(eff_colors.accent, window, cx);

        let picker_bg = make_color_picker(cur_pal.bg, window, cx);
        let picker_surface = make_color_picker(cur_pal.surface, window, cx);
        let picker_surface2 = make_color_picker(cur_pal.surface2, window, cx);
        let picker_border = make_color_picker(cur_pal.border, window, cx);
        let picker_text = make_color_picker(cur_pal.text, window, cx);
        let picker_accent = make_color_picker(cur_pal.accent, window, cx);

        let proxy_input = make_input(
            s.proxy.clone(),
            "HTTP or SOCKS5 proxy (e.g. socks5://127.0.0.1:1080 or http://host:port)",
            window,
            cx,
        );
        let udpxy_input = make_input(
            s.udpxy_url.clone(),
            "e.g. http://192.168.1.1:4022 (optional)",
            window,
            cx,
        );
        let acestream_url_input = make_input(
            s.acestream_url.clone(),
            "http://127.0.0.1:6878",
            window,
            cx,
        );
        let acestream_path_input = make_input(
            s.acestream_path.clone(),
            "Auto-detect ace_engine",
            window,
            cx,
        );
        let timeout_input = make_input(
            s.stream_timeout_secs.to_string(),
            "8",
            window,
            cx,
        );
        let external_input = make_input(
            s.external_player.clone(),
            "Automatic",
            window,
            cx,
        );
        let ffmpeg_input = make_input(
            s.ffmpeg_path.clone(),
            "ffmpeg (from PATH)",
            window,
            cx,
        );
        let rec_template_input = make_input(
            s.recording_template.clone(),
            "{channel}_{date}_{time}",
            window,
            cx,
        );

        let mut subs = Vec::new();
        subs.push(cx.subscribe_in(
            &proxy_input,
            window,
            |_, st, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                    let v = st.read(cx).value().trim().to_string();
                    store::update_settings(|s| s.proxy = v);
                    if matches!(ev, InputEvent::PressEnter { .. }) {
                        toast(cx, t("Saved"));
                    }
                }
            },
        ));
        subs.push(cx.subscribe_in(
            &udpxy_input,
            window,
            |_, st, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                    let v = st.read(cx).value().trim().to_string();
                    store::update_settings(|s| s.udpxy_url = v);
                    if matches!(ev, InputEvent::PressEnter { .. }) {
                        toast(cx, t("Saved"));
                    }
                }
            },
        ));
        subs.push(cx.subscribe_in(
            &acestream_url_input,
            window,
            |_, st, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                    let v = st.read(cx).value().trim().to_string();
                    store::update_settings(|s| s.acestream_url = v);
                    if matches!(ev, InputEvent::PressEnter { .. }) {
                        toast(cx, t("Saved"));
                    }
                }
            },
        ));
        subs.push(cx.subscribe_in(
            &acestream_path_input,
            window,
            |this: &mut Self, st, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                    let v = st.read(cx).value().trim().to_string();
                    store::update_settings(|s| s.acestream_path = v);
                    this.check_tools(cx);
                    if matches!(ev, InputEvent::PressEnter { .. }) {
                        toast(cx, t("Saved"));
                    }
                }
            },
        ));
        subs.push(cx.subscribe_in(
            &timeout_input,
            window,
            |_, st, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                    let v = st.read(cx).value().trim().parse::<u32>().unwrap_or(8);
                    store::update_settings(|s| s.stream_timeout_secs = v);
                    if matches!(ev, InputEvent::PressEnter { .. }) {
                        toast(cx, t("Saved"));
                    }
                }
            },
        ));
        subs.push(cx.subscribe_in(
            &external_input,
            window,
            |_, st, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                    let v = st.read(cx).value().trim().to_string();
                    store::update_settings(|s| s.external_player = v);
                    if matches!(ev, InputEvent::PressEnter { .. }) {
                        toast(cx, t("Saved"));
                    }
                }
            },
        ));
        subs.push(cx.subscribe_in(
            &ffmpeg_input,
            window,
            |this: &mut Self, st, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                    let v = st.read(cx).value().trim().to_string();
                    store::update_settings(|s| s.ffmpeg_path = v);
                    this.check_tools(cx);
                    if matches!(ev, InputEvent::PressEnter { .. }) {
                        toast(cx, t("Saved"));
                    }
                }
            },
        ));
        subs.push(cx.subscribe_in(
            &rec_template_input,
            window,
            |_, st, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                    let v = st.read(cx).value().trim().to_string();
                    store::update_settings(|s| {
                        s.recording_template = if v.is_empty() {
                            "{channel}_{date}_{time}".into()
                        } else {
                            v
                        };
                    });
                    if matches!(ev, InputEvent::PressEnter { .. }) {
                        toast(cx, t("Saved"));
                    }
                }
            },
        ));

        for (slot, input_entity, picker_entity) in [
            (ColorSlot::Bg, &color_bg, &picker_bg),
            (ColorSlot::Surface, &color_surface, &picker_surface),
            (ColorSlot::Surface2, &color_surface2, &picker_surface2),
            (ColorSlot::Border, &color_border, &picker_border),
            (ColorSlot::Text, &color_text, &picker_text),
            (ColorSlot::Accent, &color_accent, &picker_accent),
        ] {
            let picker_for_input = picker_entity.clone();
            subs.push(cx.subscribe_in(
                input_entity,
                window,
                move |this: &mut Self, st, ev: &InputEvent, window, cx| {
                    if !matches!(ev, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                        return;
                    }
                    let raw = st.read(cx).value().trim().to_string();
                    if raw.is_empty() {
                        store::update_settings(|s| {
                            if let Some(active_id) = s.active_custom_layout.as_deref()
                                && let Some(l) =
                                    s.custom_layouts.iter_mut().find(|l| l.id == active_id)
                            {
                                slot.set(&mut l.colors, None);
                            }
                        });
                        apply_theme(Some(window), cx);
                        this.sync_color_inputs(window, cx);
                        cx.refresh_windows();
                        return;
                    }
                    if let Some(hex) = store::parse_hex_color(&raw) {
                        let formatted = store::format_hex_color(hex);
                        if raw != formatted {
                            st.update(cx, |i, cx| i.set_value(formatted, window, cx));
                        }
                        let mut created_name: Option<String> = None;
                        store::update_settings(|s| {
                            let base_lbl = UiPreset::from_id(&s.ui_preset).short_label();
                            let (layout, created) =
                                s.ensure_active_custom_layout(base_lbl, "Custom");
                            slot.set(&mut layout.colors, Some(hex));
                            if created {
                                created_name = Some(layout.name.clone());
                            }
                        });
                        picker_for_input.update(cx, |p, cx| p.set_value(rgb(hex), window, cx));
                        apply_theme(Some(window), cx);
                        if let Some(name) = created_name {
                            toast(cx, tf!("Created custom layout: {0}", name));
                        }
                        cx.refresh_windows();
                    } else if matches!(ev, InputEvent::PressEnter { .. }) {
                        toast(cx, t("Invalid hex color (use #RRGGBB)"));
                    }
                },
            ));

            let input_for_picker = input_entity.clone();
            subs.push(cx.subscribe_in(
                picker_entity,
                window,
                move |_, _, ev: &ColorPickerEvent, window, cx| {
                    let ColorPickerEvent::Change(Some(color)) = ev else {
                        return;
                    };
                    let hex = hsla_to_hex(*color);
                    let cur = store::settings_snapshot();
                    let eff = cur.effective_custom_colors();
                    if slot.get(&eff) == Some(hex) {
                        return;
                    }
                    let mut created_name: Option<String> = None;
                    store::update_settings(|s| {
                        let base_lbl = UiPreset::from_id(&s.ui_preset).short_label();
                        let (layout, created) = s.ensure_active_custom_layout(base_lbl, "Custom");
                        slot.set(&mut layout.colors, Some(hex));
                        if created {
                            created_name = Some(layout.name.clone());
                        }
                    });
                    let formatted = store::format_hex_color(hex);
                    input_for_picker.update(cx, |i, cx| i.set_value(formatted, window, cx));
                    apply_theme(Some(window), cx);
                    if let Some(name) = created_name {
                        toast(cx, tf!("Created custom layout: {0}", name));
                    }
                    cx.refresh_windows();
                },
            ));
        }

        let mut page = Self {
            section: Section::Appearance,
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            recording: None,
            color_bg,
            color_surface,
            color_surface2,
            color_border,
            color_text,
            color_accent,
            picker_bg,
            picker_surface,
            picker_surface2,
            picker_border,
            picker_text,
            picker_accent,
            proxy_input,
            udpxy_input,
            acestream_url_input,
            acestream_path_input,
            timeout_input,
            external_input,
            ffmpeg_input,
            rec_template_input,
            detected_players: Vec::new(),
            ffmpeg_found: None,
            acestream_found: None,
            _subs: subs,
        };
        page.check_tools(cx);
        page
    }

    fn sync_color_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let snap = store::settings_snapshot();
        let eff = snap.effective_custom_colors();
        let c = &eff;
        let cur_pal = pal(cx);
        for (slot, entity, picker, resolved) in [
            (ColorSlot::Bg, &self.color_bg, &self.picker_bg, cur_pal.bg),
            (
                ColorSlot::Surface,
                &self.color_surface,
                &self.picker_surface,
                cur_pal.surface,
            ),
            (
                ColorSlot::Surface2,
                &self.color_surface2,
                &self.picker_surface2,
                cur_pal.surface2,
            ),
            (
                ColorSlot::Border,
                &self.color_border,
                &self.picker_border,
                cur_pal.border,
            ),
            (
                ColorSlot::Text,
                &self.color_text,
                &self.picker_text,
                cur_pal.text,
            ),
            (
                ColorSlot::Accent,
                &self.color_accent,
                &self.picker_accent,
                cur_pal.accent,
            ),
        ] {
            let txt = slot
                .get(c)
                .map(store::format_hex_color)
                .unwrap_or_default();
            entity.update(cx, |i, cx| i.set_value(txt, window, cx));
            picker.update(cx, |p, cx| p.set_value(resolved, window, cx));
        }
        cx.notify();
    }

    fn sync_inputs_from_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let s = store::settings_snapshot();
        self.sync_color_inputs(window, cx);
        self.proxy_input.update(cx, |i, cx| i.set_value(s.proxy.clone(), window, cx));
        self.udpxy_input.update(cx, |i, cx| i.set_value(s.udpxy_url.clone(), window, cx));
        self.acestream_url_input
            .update(cx, |i, cx| i.set_value(s.acestream_url.clone(), window, cx));
        self.acestream_path_input
            .update(cx, |i, cx| i.set_value(s.acestream_path.clone(), window, cx));
        self.timeout_input
            .update(cx, |i, cx| i.set_value(s.stream_timeout_secs.to_string(), window, cx));
        self.external_input
            .update(cx, |i, cx| i.set_value(s.external_player.clone(), window, cx));
        self.ffmpeg_input
            .update(cx, |i, cx| i.set_value(s.ffmpeg_path.clone(), window, cx));
        self.rec_template_input
            .update(cx, |i, cx| i.set_value(s.recording_template.clone(), window, cx));
        self.check_tools(cx);
        cx.notify();
    }

    fn check_tools(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let ff = blocking(|| crate::external::ffmpeg_path().is_some()).await;
            let ace = blocking(|| crate::iptv::acestream::detect_engine_binary().is_some()).await;
            let players = blocking(crate::external::detect_players).await;
            let _ = this.update(cx, |page, cx| {
                page.ffmpeg_found = Some(ff);
                page.acestream_found = Some(ace);
                page.detected_players = players;
                cx.notify();
            });
        })
        .detach();
    }

    fn on_key(&mut self, ev: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(action) = self.recording else {
            return;
        };
        cx.stop_propagation();
        if ev.keystroke.key.eq_ignore_ascii_case("escape") {
            self.recording = None;
            cx.notify();
            return;
        }
        let Some(bind) = KeyBind::from_event(ev) else {
            return;
        };
        let canonical = bind.to_canonical();
        let mut conflict = None;
        store::update_settings(|s| {
            conflict = shortcuts::set_binding(&mut s.shortcuts, action, &canonical);
        });
        self.recording = None;
        if let Some(other) = conflict {
            toast(cx, tf!("Reassigned from {0}", t(other.label())));
        }
        cx.notify();
    }

    fn render_appearance(&self, s: &Settings, cx: &mut Context<Self>) -> Div {
        let p = pal(cx);
        let themes = [
            ("dark", "Dark"),
            ("light", "Light"),
            ("system", "System"),
        ];
        let mut col = div().flex().flex_col().gap_5();
        let cur_preset = UiPreset::from_id(&s.ui_preset);
        let cur_glass = GlassTint::from_id(&s.glass_tint);
        let cur_tiling = TilingPalette::from_id(&s.tiling_palette);

        // UI Preset selector (Built-in presets + user Custom Layouts)
        let active_custom_id = s.active_custom_layout.clone();
        let custom_layouts = s.custom_layouts.clone();
        col = col.child(setting_row(
            t("UI Preset"),
            Some(t(
                "Switch between built-in layouts or your custom color layouts (editing colors automatically creates a new custom layout)",
            )),
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .children(UiPreset::ALL.iter().copied().map(|preset| {
                    let active = active_custom_id.is_none() && cur_preset == preset;
                    div()
                        .id(SharedString::from(format!("preset-{}", preset.id())))
                        .px(px(10.))
                        .py(px(5.))
                        .rounded(p.layout.btn_radius)
                        .border_1()
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .cursor_pointer()
                        .when(active, |d| {
                            d.bg(p.accent.opacity(0.15))
                                .border_color(p.border_active)
                                .text_color(p.accent)
                        })
                        .when(!active, |d| {
                            d.bg(p.surface2)
                                .border_color(p.border)
                                .text_color(p.text2)
                                .hover(move |st| {
                                    st.bg(p.hover)
                                        .border_color(p.border_strong)
                                        .text_color(p.text)
                                })
                        })
                        .child(preset.label())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            crate::ui::app::set_ui_preset(preset, window, cx);
                            this.sync_color_inputs(window, cx);
                        }))
                }))
                .children(custom_layouts.into_iter().map(|cl| {
                    let active = active_custom_id.as_deref() == Some(cl.id.as_str());
                    let id_sel = cl.id.clone();
                    let id_del = cl.id.clone();
                    let dot_col = cl
                        .colors
                        .accent
                        .map(|h| Hsla::from(rgb(h)))
                        .unwrap_or(p.accent);
                    div()
                        .id(SharedString::from(format!("clayout-{}", cl.id)))
                        .pl(px(9.))
                        .pr(px(5.))
                        .py(px(4.))
                        .rounded(p.layout.btn_radius)
                        .border_1()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .cursor_pointer()
                        .when(active, |d| {
                            d.bg(p.accent.opacity(0.15))
                                .border_color(p.border_active)
                                .text_color(p.accent)
                        })
                        .when(!active, |d| {
                            d.bg(p.surface2)
                                .border_color(p.border)
                                .text_color(p.text2)
                                .hover(move |st| {
                                    st.bg(p.hover)
                                        .border_color(p.border_strong)
                                        .text_color(p.text)
                                })
                        })
                        .child(div().size(px(7.)).rounded_full().bg(dot_col))
                        .child(cl.name)
                        .child(
                            div()
                                .id(SharedString::from(format!("clayout-del-{}", cl.id)))
                                .size(px(16.))
                                .rounded_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .hover(move |st| st.bg(p.hover))
                                .child(icon("x").size(px(10.)).text_color(p.text3))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    let mut next_base: Option<UiPreset> = None;
                                    store::update_settings(|s| {
                                        let was_active =
                                            s.active_custom_layout.as_deref() == Some(&id_del);
                                        if s.delete_custom_layout(&id_del) && was_active {
                                            next_base = Some(UiPreset::from_id(&s.ui_preset));
                                        }
                                    });
                                    if let Some(base) = next_base {
                                        crate::ui::app::set_ui_preset(base, window, cx);
                                    } else {
                                        apply_theme(Some(window), cx);
                                    }
                                    this.sync_color_inputs(window, cx);
                                    cx.refresh_windows();
                                })),
                        )
                        .on_click(cx.listener(move |this, _, window, cx| {
                            crate::ui::app::set_custom_layout(&id_sel, window, cx);
                            this.sync_color_inputs(window, cx);
                        }))
                })),
            cx,
        ));

        if cur_preset == UiPreset::Glass {
            col = col.child(setting_row(
                t("Glass tint"),
                None,
                div()
                    .flex()
                    .gap_2()
                    .children(GlassTint::ALL.iter().copied().map(|tint| {
                        let active = cur_glass == tint;
                        choice_btn(
                            SharedString::from(format!("gtint-{}", tint.id())),
                            tint.label(),
                            active,
                            cx,
                            move |window, cx| {
                                crate::ui::app::set_glass_tint(tint, window, cx);
                            },
                        )
                    })),
                cx,
            ));
        }

        if cur_preset == UiPreset::Tiling {
            col = col.child(setting_row(
                t("Tiling color palette"),
                None,
                div()
                    .flex()
                    .gap_2()
                    .children(TilingPalette::ALL.iter().copied().map(|tp| {
                        let active = cur_tiling == tp;
                        choice_btn(
                            SharedString::from(format!("tpal-{}", tp.id())),
                            tp.label(),
                            active,
                            cx,
                            move |window, cx| {
                                crate::ui::app::set_tiling_palette(tp, window, cx);
                            },
                        )
                    })),
                cx,
            ));
        }

        // Theme selector
        col = col.child(setting_row(
            t("Theme"),
            None,
            div().flex().gap_2().children(themes.into_iter().map(|(val, lbl)| {
                let active = s.theme == val;
                choice_btn(
                    SharedString::from(format!("theme-{val}")),
                    t(lbl),
                    active,
                    cx,
                    move |window, cx| {
                        store::update_settings(|s| s.theme = val.into());
                        apply_theme(Some(window), cx);
                        cx.refresh_windows();
                    },
                )
            })),
            cx,
        ));

        // Accent color swatches
        col = col.child(setting_row(
            t("Accent color"),
            None,
            div()
                .flex()
                .items_center()
                .gap_2()
                .children(app_icon::ACCENTS.into_iter().map(|hex| {
                    let active = app_icon::icon_accent(s.accent) == hex;
                    div()
                        .id(SharedString::from(format!("accent-{hex:06x}")))
                        .size_7()
                        .rounded_full()
                        .bg(rgb(hex))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(active, |d| d.border_2().border_color(p.text))
                        .when(active, |d| d.child(icon("check").size_3().text_color(white())))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            store::update_settings(|s| {
                                s.accent = hex;
                                if let Some(active_id) = s.active_custom_layout.as_deref()
                                    && let Some(l) =
                                        s.custom_layouts.iter_mut().find(|l| l.id == active_id)
                                {
                                    l.colors.accent = None;
                                }
                            });
                            apply_theme(Some(window), cx);
                            this.sync_color_inputs(window, cx);
                            app_icon::apply_with_window(Some(window), cx);
                            cx.refresh_windows();
                        }))
                })),
            cx,
        ));

        // Custom Colors card: Community Color Schemes + 6 Visual ColorPickers & Hex Inputs + Export/Import JSON
        let custom = s.effective_custom_colors();
        let has_custom = !custom.is_empty();
        let color_rows = [
            (
                "Background",
                ColorSlot::Bg,
                self.color_bg.clone(),
                self.picker_bg.clone(),
                p.bg,
            ),
            (
                "Surface",
                ColorSlot::Surface,
                self.color_surface.clone(),
                self.picker_surface.clone(),
                p.surface,
            ),
            (
                "Elevated",
                ColorSlot::Surface2,
                self.color_surface2.clone(),
                self.picker_surface2.clone(),
                p.surface2,
            ),
            (
                "Border",
                ColorSlot::Border,
                self.color_border.clone(),
                self.picker_border.clone(),
                p.border,
            ),
            (
                "Text",
                ColorSlot::Text,
                self.color_text.clone(),
                self.picker_text.clone(),
                p.text,
            ),
            (
                "Accent",
                ColorSlot::Accent,
                self.color_accent.clone(),
                self.picker_accent.clone(),
                p.accent,
            ),
        ];

        col = col.child(
            div()
                .p_4()
                .rounded(p.layout.card_radius)
                .bg(p.surface)
                .border_1()
                .border_color(p.border)
                .flex()
                .flex_col()
                .gap_3p5()
                // Header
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
                                .gap_0p5()
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(p.text)
                                        .child(t("Custom colors").to_string()),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(p.text2)
                                        .child(
                                            t("Pick a community color scheme, fine-tune individual hex values (#RRGGBB), or export/import a theme JSON")
                                                .to_string(),
                                        ),
                                ),
                        )
                        .when(has_custom, |row| {
                            row.child(
                                div()
                                    .id("colors-reset-all")
                                    .px(px(10.))
                                    .py(px(4.))
                                    .rounded(p.layout.btn_radius)
                                    .bg(p.surface2)
                                    .border_1()
                                    .border_color(p.border)
                                    .hover(move |st| st.bg(p.hover).border_color(p.border_strong))
                                    .cursor_pointer()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(p.text2)
                                    .child(t("Reset colors").to_string())
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        store::update_settings(|s| {
                                            if let Some(active_id) =
                                                s.active_custom_layout.as_deref()
                                                && let Some(l) = s
                                                    .custom_layouts
                                                    .iter_mut()
                                                    .find(|l| l.id == active_id)
                                            {
                                                l.colors = store::CustomColors::default();
                                            }
                                        });
                                        apply_theme(Some(window), cx);
                                        this.sync_color_inputs(window, cx);
                                        toast(cx, t("Custom colors reset to preset defaults"));
                                        cx.refresh_windows();
                                    })),
                            )
                        }),
                )
                // Row 1: 1-click Community Color Schemes
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            div()
                                .id("scheme-default")
                                .px(px(10.))
                                .py(px(5.))
                                .rounded(p.layout.btn_radius)
                                .border_1()
                                .cursor_pointer()
                                .text_size(px(11.5))
                                .font_weight(FontWeight::MEDIUM)
                                .when(!has_custom, |d| {
                                    d.bg(p.accent.opacity(0.15))
                                        .border_color(p.border_active)
                                        .text_color(p.accent)
                                })
                                .when(has_custom, |d| {
                                    d.bg(p.surface2)
                                        .border_color(p.border)
                                        .text_color(p.text2)
                                        .hover(move |st| {
                                            st.bg(p.hover)
                                                .border_color(p.border_strong)
                                                .text_color(p.text)
                                        })
                                })
                                .child(t("Default").to_string())
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    crate::ui::app::set_ui_preset(cur_preset, window, cx);
                                    this.sync_color_inputs(window, cx);
                                })),
                        )
                        .children(COLOR_SCHEMES.iter().copied().map(|scheme| {
                            let active = scheme.matches(&custom);
                            div()
                                .id(SharedString::from(format!("scheme-{}", scheme.id)))
                                .px(px(10.))
                                .py(px(5.))
                                .rounded(p.layout.btn_radius)
                                .border_1()
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .text_size(px(11.5))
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
                                        .hover(move |st| {
                                            st.bg(p.hover)
                                                .border_color(p.border_strong)
                                                .text_color(p.text)
                                        })
                                })
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(2.))
                                        .child(
                                            div()
                                                .size(px(8.))
                                                .rounded_full()
                                                .bg(rgb(scheme.surface))
                                                .border_1()
                                                .border_color(rgb(scheme.border)),
                                        )
                                        .child(
                                            div()
                                                .size(px(8.))
                                                .rounded_full()
                                                .bg(rgb(scheme.accent)),
                                        ),
                                )
                                .child(scheme.name)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    let mut created_name: Option<String> = None;
                                    store::update_settings(|s| {
                                        let base_lbl =
                                            UiPreset::from_id(&s.ui_preset).short_label();
                                        let (layout, created) =
                                            s.ensure_active_custom_layout(base_lbl, scheme.name);
                                        layout.colors = scheme.to_custom_colors();
                                        if created {
                                            created_name = Some(layout.name.clone());
                                        }
                                    });
                                    apply_theme(Some(window), cx);
                                    this.sync_color_inputs(window, cx);
                                    if let Some(name) = created_name {
                                        toast(cx, tf!("Created custom layout: {0}", name));
                                    }
                                    cx.refresh_windows();
                                }))
                        })),
                )
                // Row 2: 6 Visual Color Pickers + Manual Hex Inputs
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(10.))
                        .children(color_rows.into_iter().map(
                            |(lbl, slot, input, picker, resolved)| {
                                let is_overridden = slot.get(&custom).is_some();
                                let resolved_hex = store::format_hex_color(hsla_to_hex(resolved));
                                let featured = vec![
                                    rgb(0x090B0E).into(),
                                    rgb(0x11141A).into(),
                                    rgb(0x171B24).into(),
                                    rgb(0x1F2532).into(),
                                    rgb(0x282A36).into(),
                                    rgb(0x2E3440).into(),
                                    rgb(0x38BDF8).into(),
                                    rgb(0x6366F1).into(),
                                    rgb(0x5E6AD2).into(),
                                    rgb(0x10B981).into(),
                                    rgb(0xF59E0B).into(),
                                    rgb(0xEF4444).into(),
                                ];
                                div()
                                    .w(px(230.))
                                    .p(px(8.))
                                    .rounded(if p.preset == UiPreset::Glass {
                                        px(10.)
                                    } else {
                                        p.layout.card_radius
                                    })
                                    .bg(p.bg)
                                    .border_1()
                                    .border_color(if is_overridden {
                                        p.border_active
                                    } else {
                                        p.border
                                    })
                                    .flex()
                                    .flex_col()
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(6.))
                                            .child(
                                                div()
                                                    .text_size(px(11.5))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(p.text)
                                                    .child(t(lbl).to_string()),
                                            )
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(4.))
                                                    .child(
                                                        div()
                                                            .font_family(MONO_FONT)
                                                            .text_size(px(10.))
                                                            .text_color(p.text3)
                                                            .child(resolved_hex),
                                                    )
                                                    .when(is_overridden, |r| {
                                                        r.child(
                                                            div()
                                                                .id(SharedString::from(format!(
                                                                    "clr-rst-{lbl}"
                                                                )))
                                                                .size(px(16.))
                                                                .rounded(px(4.))
                                                                .flex()
                                                                .items_center()
                                                                .justify_center()
                                                                .cursor_pointer()
                                                                .hover(move |st| st.bg(p.hover))
                                                                .child(
                                                                    icon("x")
                                                                        .size(px(10.))
                                                                        .text_color(p.text2),
                                                                )
                                                                .on_click(cx.listener(
                                                                    move |this, _, window, cx| {
                                                                        store::update_settings(
                                                                            |s| {
                                                                                if let Some(
                                                                                    active_id,
                                                                                ) = s
                                                                                    .active_custom_layout
                                                                                    .as_deref()
                                                                                    && let Some(l) = s
                                                                                        .custom_layouts
                                                                                        .iter_mut()
                                                                                        .find(|l| {
                                                                                            l.id == active_id
                                                                                        })
                                                                                {
                                                                                    slot.set(
                                                                                        &mut l.colors,
                                                                                        None,
                                                                                    );
                                                                                }
                                                                            },
                                                                        );
                                                                        apply_theme(
                                                                            Some(window),
                                                                            cx,
                                                                        );
                                                                        this.sync_color_inputs(
                                                                            window, cx,
                                                                        );
                                                                        cx.refresh_windows();
                                                                    },
                                                                )),
                                                        )
                                                    }),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.))
                                            .child(
                                                ColorPicker::new(&picker)
                                                    .featured_colors(featured),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .font_family(MONO_FONT)
                                                    .child(Input::new(&input)),
                                            ),
                                    )
                            },
                        )),
                )
                // Row 3: Export / Import Theme JSON
                .child(
                    div()
                        .pt_2()
                        .border_t_1()
                        .border_color(p.border)
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(small_btn(
                            "theme-export-json",
                            t("Export Theme (JSON)"),
                            cx,
                            move |_, cx| {
                                let snap = store::settings_snapshot();
                                let cur_pal = pal(cx);
                                let active_cl = snap.active_custom_layout_ref();
                                let eff = snap.effective_custom_colors();
                                let colors = if eff.is_empty() {
                                    store::CustomColors {
                                        bg: Some(hsla_to_hex(cur_pal.bg)),
                                        surface: Some(hsla_to_hex(cur_pal.surface)),
                                        surface2: Some(hsla_to_hex(cur_pal.surface2)),
                                        border: Some(hsla_to_hex(cur_pal.border)),
                                        text: Some(hsla_to_hex(cur_pal.text)),
                                        accent: Some(hsla_to_hex(cur_pal.accent)),
                                    }
                                } else {
                                    eff
                                };
                                let export_name = active_cl
                                    .map(|l| l.name.clone())
                                    .unwrap_or_else(|| format!("StreamTV {}", cur_pal.preset.label()));
                                let payload = ThemeExportFile {
                                    version: 1,
                                    name: export_name,
                                    ui_preset: Some(
                                        active_cl
                                            .map(|l| l.base_preset.clone())
                                            .unwrap_or_else(|| snap.ui_preset.clone()),
                                    ),
                                    glass_tint: Some(
                                        active_cl
                                            .map(|l| l.glass_tint.clone())
                                            .unwrap_or_else(|| snap.glass_tint.clone()),
                                    ),
                                    tiling_palette: Some(
                                        active_cl
                                            .map(|l| l.tiling_palette.clone())
                                            .unwrap_or_else(|| snap.tiling_palette.clone()),
                                    ),
                                    colors,
                                };
                                let dir = store::data_dir();
                                let rx =
                                    cx.prompt_for_new_path(&dir, Some("streamtv-theme.json"));
                                cx.spawn(async move |cx| {
                                    if let Ok(Ok(Some(path))) = rx.await {
                                        let p_str = path.to_string_lossy().into_owned();
                                        let res = blocking(move || -> anyhow::Result<()> {
                                            let json = serde_json::to_vec_pretty(&payload)?;
                                            store::atomic_write_file(&path, &json)
                                        })
                                        .await;
                                        cx.update(|cx| match res {
                                            Ok(()) => {
                                                toast(cx, tf!("Theme exported to {0}", p_str));
                                            }
                                            Err(e) => {
                                                toast(cx, tf!("Theme export failed: {0}", e));
                                            }
                                        });
                                    }
                                })
                                .detach();
                            },
                        ))
                        .child(small_btn(
                            "theme-import-json",
                            t("Import Theme (JSON)"),
                            cx,
                            {
                                let settings_entity = cx.entity().downgrade();
                                move |window, cx| {
                                    let win = window.window_handle();
                                    let settings_entity = settings_entity.clone();
                                    let rx = cx.prompt_for_paths(PathPromptOptions {
                                        files: true,
                                        directories: false,
                                        multiple: false,
                                        prompt: Some(t("Import Theme (JSON)").into()),
                                    });
                                    cx.spawn(async move |cx| {
                                        if let Ok(Ok(Some(paths))) = rx.await
                                            && let Some(path) = paths.into_iter().next()
                                        {
                                            let res = blocking(move || -> anyhow::Result<ThemeExportFile> {
                                                let meta = std::fs::metadata(&path)?;
                                                if meta.len() > 256 * 1024 {
                                                    anyhow::bail!("theme file too large");
                                                }
                                                let raw = std::fs::read_to_string(&path)?;
                                                if let Ok(tf) =
                                                    serde_json::from_str::<ThemeExportFile>(&raw)
                                                {
                                                    Ok(tf)
                                                } else {
                                                    let colors =
                                                        serde_json::from_str::<store::CustomColors>(
                                                            &raw,
                                                        )?;
                                                    Ok(ThemeExportFile {
                                                        version: 1,
                                                        name: path
                                                            .file_stem()
                                                            .map(|s| {
                                                                s.to_string_lossy().into_owned()
                                                            })
                                                            .unwrap_or_else(|| "Custom".into()),
                                                        ui_preset: None,
                                                        glass_tint: None,
                                                        tiling_palette: None,
                                                        colors,
                                                    })
                                                }
                                            })
                                            .await;
                                            cx.update(|cx| match res {
                                                Ok(imported) => {
                                                    let raw_name = if imported.name.trim().is_empty() {
                                                        "Custom".to_string()
                                                    } else {
                                                        imported.name
                                                    };
                                                    let mut new_id = String::new();
                                                    let mut final_name = raw_name.clone();
                                                    store::update_settings(|s| {
                                                        let base_preset = imported
                                                            .ui_preset
                                                            .as_deref()
                                                            .map(|p| UiPreset::from_id(p).id().to_string())
                                                            .unwrap_or_else(|| s.ui_preset.clone());
                                                        let glass_tint = imported
                                                            .glass_tint
                                                            .as_deref()
                                                            .map(|g| GlassTint::from_id(g).id().to_string())
                                                            .unwrap_or_else(|| s.glass_tint.clone());
                                                        let tiling_palette = imported
                                                            .tiling_palette
                                                            .as_deref()
                                                            .map(|tp| TilingPalette::from_id(tp).id().to_string())
                                                            .unwrap_or_else(|| s.tiling_palette.clone());
                                                        let created = s.add_custom_layout(
                                                            raw_name,
                                                            base_preset,
                                                            glass_tint,
                                                            tiling_palette,
                                                            imported.colors,
                                                        );
                                                        new_id = created.id.clone();
                                                        final_name = created.name.clone();
                                                    });
                                                    let _ = win.update(cx, |_, window, cx| {
                                                        crate::ui::app::set_custom_layout(
                                                            &new_id, window, cx,
                                                        );
                                                        if let Some(pg) = settings_entity.upgrade()
                                                        {
                                                            pg.update(cx, |this, cx| {
                                                                this.sync_color_inputs(window, cx);
                                                            });
                                                        }
                                                    });
                                                    toast(cx, tf!("Theme imported: {0}", final_name));
                                                    cx.refresh_windows();
                                                }
                                                Err(e) => {
                                                    toast(cx, tf!("Theme import failed: {0}", e));
                                                }
                                            });
                                        }
                                    })
                                    .detach();
                                }
                            },
                        )),
                ),
        );

        // Language
        col = col.child(setting_row(
            t("Language"),
            None,
            div()
                .flex()
                .gap_2()
                .children(AppLanguage::OPTIONS.iter().copied().map(|(lang, label)| {
                    let active = s.app_language == lang;
                    choice_btn(
                        SharedString::from(format!("lang-{}", lang.code())),
                        label,
                        active,
                        cx,
                        move |_, cx| {
                            store::update_settings(|s| s.app_language = lang);
                            crate::i18n::apply_component_locale();
                            cx.refresh_windows();
                        },
                    )
                })),
            cx,
        ));

        // UI scale
        let pct = (s.ui_scale * 100.0).round() as i32;
        col = col.child(setting_row(
            t("Interface scale"),
            None,
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(small_btn("scale-down", "-", cx, |window, cx| {
                    store::update_settings(|s| s.ui_scale = store::ui_scale_step(s.ui_scale, -1));
                    apply_theme(Some(window), cx);
                    cx.refresh_windows();
                }))
                .child(
                    div()
                        .w(px(52.))
                        .text_center()
                        .text_sm()
                        .text_color(p.text)
                        .child(format!("{pct}%")),
                )
                .child(small_btn("scale-up", "+", cx, |window, cx| {
                    store::update_settings(|s| s.ui_scale = store::ui_scale_step(s.ui_scale, 1));
                    apply_theme(Some(window), cx);
                    cx.refresh_windows();
                }))
                .child(small_btn("scale-reset", t("Reset"), cx, |window, cx| {
                    store::update_settings(|s| s.ui_scale = store::UI_SCALE_DEFAULT);
                    apply_theme(Some(window), cx);
                    cx.refresh_windows();
                })),
            cx,
        ));

        // Animations
        col = col.child(setting_row(
            t("Animations"),
            None,
            div()
                .flex()
                .flex_wrap()
                .gap_2()
                .children(motion::OPTIONS.iter().copied().map(|(val, lbl)| {
                    let active = s.animations == val;
                    choice_btn(
                        SharedString::from(format!("anim-{val}")),
                        t(lbl),
                        active,
                        cx,
                        move |_, cx| {
                            store::update_settings(|s| s.animations = val.into());
                            cx.refresh_windows();
                        },
                    )
                })),
            cx,
        ));

        // Channel sidebar position (Left / Right)
        let sides = [("left", "Left"), ("right", "Right")];
        col = col.child(setting_row(
            t("Channel sidebar position"),
            None,
            div().flex().gap_2().children(sides.into_iter().map(|(val, lbl)| {
                let active = s.sidebar_side == val;
                choice_btn(
                    SharedString::from(format!("side-{val}")),
                    t(lbl),
                    active,
                    cx,
                    move |_, cx| {
                        store::update_settings(|s| s.sidebar_side = val.into());
                        cx.refresh_windows();
                    },
                )
            })),
            cx,
        ));

        // Windows minimize to tray
        #[cfg(windows)]
        {
            col = col.child(toggle_row(
                "minimize-tray",
                t("Minimize to system tray"),
                Some(t(
                    "Keep StreamTV running in the Windows notification area when minimized",
                )),
                s.minimize_to_tray,
                cx,
                |on, _, cx| {
                    store::update_settings(|s| s.minimize_to_tray = on);
                    cx.refresh_windows();
                },
            ));
        }

        col
    }

    fn render_player(&self, s: &Settings, cx: &mut Context<Self>) -> Div {
        let p = pal(cx);
        let sp = cx.entity().downgrade();
        let mut col = div().flex().flex_col().gap_5();

        col = col.child(toggle_row(
            "hwdec",
            t("Hardware decoding"),
            Some(t("Use GPU video decoding when available")),
            s.hwdec,
            cx,
            {
                let sp = sp.clone();
                move |on, _, cx| {
                    store::update_settings(|s| s.hwdec = on);
                    player_ctrl::player(cx).update(cx, |pl, _| pl.apply_settings());
                    notify_settings_page(&sp, cx);
                }
            },
        ));

        col = col.child(toggle_row(
            "deinterlace",
            t("Deinterlace"),
            Some(t("Smooth interlaced 1080i / 576i TV broadcasts")),
            s.deinterlace,
            cx,
            {
                let sp = sp.clone();
                move |on, _, cx| {
                    store::update_settings(|s| s.deinterlace = on);
                    player_ctrl::player(cx).update(cx, |pl, _| pl.apply_settings());
                    notify_settings_page(&sp, cx);
                }
            },
        ));

        col = col.child(setting_row(
            t("Aspect ratio"),
            None,
            div()
                .flex()
                .flex_wrap()
                .gap_2()
                .children(aspect::MODES.iter().copied().map(|(val, lbl)| {
                    let active = s.aspect_mode == val;
                    let sp = sp.clone();
                    choice_btn(
                        SharedString::from(format!("aspect-{val}")),
                        t(lbl),
                        active,
                        cx,
                        move |_, cx| {
                            store::update_settings(|s| s.aspect_mode = val.into());
                            let pl = player_ctrl::player(cx);
                            let vf = pl.read(cx).video_frame.clone();
                            vf.update(cx, |_, cx| cx.notify());
                            pl.update(cx, |_, cx| cx.notify());
                            notify_settings_page(&sp, cx);
                        },
                    )
                })),
            cx,
        ));

        col = col.child(setting_row(
            t("Audio equalizer"),
            None,
            div().flex().flex_wrap().gap_2().children(
                player_ctrl::EQ_PRESETS.iter().copied().map(|(val, lbl, _)| {
                    let active = s.eq_preset == val;
                    let sp = sp.clone();
                    choice_btn(
                        SharedString::from(format!("eq-{val}")),
                        t(lbl),
                        active,
                        cx,
                        move |_, cx| {
                            store::update_settings(|s| s.eq_preset = val.into());
                            player_ctrl::player(cx).update(cx, |pl, _| pl.apply_settings());
                            notify_settings_page(&sp, cx);
                        },
                    )
                }),
            ),
            cx,
        ));

        col = col.child(toggle_row(
            "dblclick-fs",
            t("Double-click for fullscreen"),
            None,
            s.double_click_fullscreen,
            cx,
            {
                let sp = sp.clone();
                move |on, _, cx| {
                    store::update_settings(|s| s.double_click_fullscreen = on);
                    notify_settings_page(&sp, cx);
                }
            },
        ));

        col = col.child(toggle_row(
            "wheel-vol",
            t("Mouse wheel adjusts volume"),
            None,
            s.video_wheel_volume,
            cx,
            {
                let sp = sp.clone();
                move |on, _, cx| {
                    store::update_settings(|s| s.video_wheel_volume = on);
                    notify_settings_page(&sp, cx);
                }
            },
        ));

        col = col.child(toggle_row(
            "pip-on-top",
            t("PiP always on top"),
            None,
            s.pip_always_on_top,
            cx,
            {
                let sp = sp.clone();
                move |on, _, cx| {
                    store::update_settings(|s| s.pip_always_on_top = on);
                    crate::ui::pip::apply_always_on_top(cx);
                    notify_settings_page(&sp, cx);
                }
            },
        ));

        col = col.child(toggle_row(
            "auto-pip",
            t("Automatic picture-in-picture"),
            Some(t("Automatically open PiP when minimizing the main window while watching TV")),
            s.auto_pip,
            cx,
            {
                let sp = sp.clone();
                move |on, _, cx| {
                    store::update_settings(|s| s.auto_pip = on);
                    notify_settings_page(&sp, cx);
                }
            },
        ));

        col = col.child(toggle_row(
            "hide-dead-ch",
            t("Hide dead channels & sources"),
            Some(t("Hide dead channels, dead backup stream sources, and failed playlists")),
            s.hide_dead_channels,
            cx,
            {
                let sp = sp.clone();
                move |on, _, cx| {
                    store::update_settings(|s| s.hide_dead_channels = on);
                    crate::ui::app::notify_catalog_changed(cx);
                    notify_settings_page(&sp, cx);
                }
            },
        ));

        col = col.child(toggle_row(
            "hide-slow-ch",
            t("Hide slow channels & sources"),
            Some(t("Hide channels and backup stream sources marked Slow by Stream Health Check")),
            s.hide_slow_channels,
            cx,
            {
                let sp = sp.clone();
                move |on, _, cx| {
                    store::update_settings(|s| s.hide_slow_channels = on);
                    crate::ui::app::notify_catalog_changed(cx);
                    notify_settings_page(&sp, cx);
                }
            },
        ));

        let epg_off = s.epg_offset_hours;
        let epg_off_str = if epg_off >= 0 {
            format!("+{epg_off}h")
        } else {
            format!("{epg_off}h")
        };
        col = col.child(setting_row(
            t("EPG offset"),
            Some(t("Global timezone adjustment applied to all XMLTV schedules")),
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(small_btn("epg-set-dec", "-", cx, {
                    let sp = sp.clone();
                    move |_, cx| {
                        store::update_settings(|s| {
                            s.epg_offset_hours = (s.epg_offset_hours - 1).clamp(-12, 12);
                        });
                        crate::ui::app::notify_catalog_changed(cx);
                        notify_settings_page(&sp, cx);
                    }
                }))
                .child(
                    div()
                        .w(px(44.))
                        .text_center()
                        .text_sm()
                        .text_color(p.text)
                        .child(epg_off_str),
                )
                .child(small_btn("epg-set-inc", "+", cx, {
                    let sp = sp.clone();
                    move |_, cx| {
                        store::update_settings(|s| {
                            s.epg_offset_hours = (s.epg_offset_hours + 1).clamp(-12, 12);
                        });
                        crate::ui::app::notify_catalog_changed(cx);
                        notify_settings_page(&sp, cx);
                    }
                }))
                .child(small_btn("epg-set-rst", t("Reset"), cx, {
                    let sp = sp.clone();
                    move |_, cx| {
                        store::update_settings(|s| s.epg_offset_hours = 0);
                        crate::ui::app::notify_catalog_changed(cx);
                        notify_settings_page(&sp, cx);
                    }
                })),
            cx,
        ));

        // External player
        let detected = self.detected_players.clone();
        let ext_input = self.external_input.clone();
        col = col.child(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .p_4()
                .rounded(p.layout.card_radius)
                .bg(p.surface)
                .border_1()
                .border_color(p.border)
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.text)
                        .child(t("External player").to_string()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(p.text2)
                        .child(
                            t("Open streams with an installed media player such as VLC or mpv")
                                .to_string(),
                        ),
                )
                .child(div().w_full().child(Input::new(&ext_input)))
                .when(!detected.is_empty(), |d| {
                    let ext_for_auto = ext_input.clone();
                    d.child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .mt_1()
                            .child(choice_btn(
                                "ext-auto",
                                t("Automatic"),
                                s.external_player.is_empty(),
                                cx,
                                move |window, cx| {
                                    store::update_settings(|s| s.external_player.clear());
                                    ext_for_auto.update(cx, |i, cx| i.set_value("", window, cx));
                                    cx.refresh_windows();
                                },
                            ))
                            .children(detected.into_iter().map(|dp| {
                                let active = s.external_player == dp.command;
                                let cmd = dp.command.clone();
                                let ext_i = ext_input.clone();
                                choice_btn(
                                    SharedString::from(format!("ext-{}", dp.name)),
                                    dp.name,
                                    active,
                                    cx,
                                    move |window, cx| {
                                        let c = cmd.clone();
                                        store::update_settings(|s| s.external_player = c.clone());
                                        ext_i.update(cx, |i, cx| i.set_value(c, window, cx));
                                        cx.refresh_windows();
                                    },
                                )
                            })),
                    )
                }),
        );

        // FFmpeg status & custom path
        let ff_badge = match self.ffmpeg_found {
            Some(true) => (t("Installed"), p.status_live),
            Some(false) => (t("Not found"), p.accent_4k),
            None => ("…", p.text3),
        };
        col = col.child(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .p_4()
                .rounded(p.layout.card_radius)
                .bg(p.surface)
                .border_1()
                .border_color(p.border)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(p.text)
                                .child(t("FFmpeg").to_string()),
                        )
                        .child(
                            div()
                                .font_family(MONO_FONT)
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(ff_badge.1)
                                .child(ff_badge.0.to_string()),
                        ),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(p.text2)
                        .child(t("Used for recording and remuxing IPTV streams").to_string()),
                )
                .child(
                    div()
                        .w_full()
                        .child(Input::new(&self.ffmpeg_input)),
                ),
        );

        // Recording output folder, filename template & format
        let rec_dir_actual = crate::iptv::record::recordings_dir();
        let rec_dir_disp = rec_dir_actual.to_string_lossy().into_owned();
        let rec_dir_open = rec_dir_actual.clone();
        let rec_formats = [("ts", "TS"), ("mp4", "MP4"), ("mkv", "MKV")];
        col = col.child(
            div()
                .flex()
                .flex_col()
                .gap_3()
                .p_4()
                .rounded(p.layout.card_radius)
                .bg(p.surface)
                .border_1()
                .border_color(p.border)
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
                                .min_w_0()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(p.text)
                                        .child(t("Recording folder & format").to_string()),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(p.text2)
                                        .truncate()
                                        .child(rec_dir_disp),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(small_btn("rec-choose-dir", t("Browse…"), cx, |_, cx| {
                                    let rx = cx.prompt_for_paths(PathPromptOptions {
                                        files: false,
                                        directories: true,
                                        multiple: false,
                                        prompt: Some(t("Choose recording folder").into()),
                                    });
                                    cx.spawn(async move |cx| {
                                        if let Ok(Ok(Some(paths))) = rx.await
                                            && let Some(dir) = paths.into_iter().next()
                                        {
                                            let s = dir.to_string_lossy().into_owned();
                                            store::update_settings(|st| st.recording_dir = s);
                                            cx.update(|cx| {
                                                toast(cx, t("Saved"));
                                                cx.refresh_windows();
                                            });
                                        }
                                    })
                                    .detach();
                                }))
                                .child(small_btn(
                                    "rec-open-folder",
                                    t("Open folder"),
                                    cx,
                                    move |_, _| {
                                        let _ = open::that_detached(&rec_dir_open);
                                    },
                                )),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(200.))
                                .child(Input::new(&self.rec_template_input)),
                        )
                        .child(div().flex().gap_1p5().children(rec_formats.into_iter().map(
                            |(val, lbl)| {
                                let active = s.recording_format == val;
                                let sp = sp.clone();
                                choice_btn(
                                    SharedString::from(format!("recfmt-{val}")),
                                    lbl,
                                    active,
                                    cx,
                                    move |_, cx| {
                                        store::update_settings(|st| {
                                            st.recording_format = val.into()
                                        });
                                        notify_settings_page(&sp, cx);
                                    },
                                )
                            },
                        ))),
                ),
        );

        // Timeshift RAM buffer size
        let ts_sizes: &[u32] = &[64, 128, 256, 512];
        col = col.child(setting_row(
            t("Timeshift buffer"),
            Some(t("RAM buffer for pausing and rewinding live TV streams")),
            div()
                .flex()
                .gap_2()
                .children(ts_sizes.iter().copied().map(|mb| {
                    let active = s.timeshift_mb == mb;
                    let sp = sp.clone();
                    choice_btn(
                        SharedString::from(format!("tsbuf-{mb}")),
                        &format!("{mb} MB"),
                        active,
                        cx,
                        move |_, cx| {
                            store::update_settings(|st| st.timeshift_mb = mb);
                            notify_settings_page(&sp, cx);
                        },
                    )
                })),
            cx,
        ));

        col
    }

    fn render_shortcuts(&self, s: &Settings, cx: &mut Context<Self>) -> Div {
        let p = pal(cx);
        let sp = cx.entity().downgrade();
        let mut col = div().flex().flex_col().gap_5();

        col = col.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_sm()
                        .text_color(p.text2)
                        .child(format!("{} IPTV actions", shortcuts::ALL.len())),
                )
                .child(small_btn("reset-all-keys", t("Reset all"), cx, {
                    let sp = sp.clone();
                    move |_, cx| {
                        store::update_settings(|s| shortcuts::reset_all(&mut s.shortcuts));
                        notify_settings_page(&sp, cx);
                    }
                })),
        );

        for &cat in Category::ALL {
            let mut group = div()
                .flex()
                .flex_col()
                .gap_2()
                .p_4()
                .rounded(p.layout.card_radius)
                .bg(p.surface)
                .border_1()
                .border_color(p.border)
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.text)
                        .mb_1()
                        .child(t(cat.title()).to_string()),
                );

            for &action in shortcuts::ALL.iter().filter(|a| a.category() == cat) {
                let is_rec = self.recording == Some(action);
                let disp = shortcuts::display_for(&s.shortcuts, action);
                let custom = shortcuts::is_custom(&s.shortcuts, action);
                let btn_text = if is_rec {
                    t("Press a key…").to_string()
                } else if disp.is_empty() {
                    t("Unassigned").to_string()
                } else {
                    disp
                };

                group = group.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .py_1p5()
                        .border_t_1()
                        .border_color(p.border)
                        .child(
                            div()
                                .text_sm()
                                .text_color(p.text)
                                .child(t(action.label()).to_string()),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .id(SharedString::from(format!("kb-{}", action.id())))
                                        .px_3()
                                        .py_1()
                                        .min_w(px(96.))
                                        .text_center()
                                        .rounded(p.layout.btn_radius)
                                        .border_1()
                                        .font_family(MONO_FONT)
                                        .text_xs()
                                        .font_weight(FontWeight::MEDIUM)
                                        .cursor_pointer()
                                        .when(is_rec, |d| {
                                            d.bg(p.accent.opacity(0.18))
                                                .border_color(p.border_active)
                                                .text_color(p.accent)
                                        })
                                        .when(!is_rec, |d| {
                                            d.bg(p.surface2)
                                                .border_color(p.border)
                                                .text_color(p.text)
                                                .hover(move |st| {
                                                    st.bg(p.hover).border_color(p.border_strong)
                                                })
                                        })
                                        .child(btn_text)
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.recording = Some(action);
                                            window.focus(&this.focus, cx);
                                            cx.notify();
                                        })),
                                )
                                .when(custom, |d| {
                                    let sp = sp.clone();
                                    d.child(small_btn(
                                        SharedString::from(format!("kb-rst-{}", action.id())),
                                        t("Reset"),
                                        cx,
                                        move |_, cx| {
                                            store::update_settings(|s| {
                                                shortcuts::reset_binding(&mut s.shortcuts, action);
                                            });
                                            notify_settings_page(&sp, cx);
                                        },
                                    ))
                                }),
                        ),
                );
            }

            col = col.child(group);
        }

        col
    }

    fn render_network(&self, s: &Settings, cx: &mut Context<Self>) -> Div {
        let p = pal(cx);
        let sp = cx.entity().downgrade();
        let mut col = div().flex().flex_col().gap_5();

        col = col.child(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .p_4()
                .rounded(p.layout.card_radius)
                .bg(p.surface)
                .border_1()
                .border_color(p.border)
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.text)
                        .child(t("Proxy").to_string()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(p.text2)
                        .child(
                            t("HTTP or SOCKS5 proxy (e.g. socks5://127.0.0.1:1080 or http://host:port)")
                                .to_string(),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .child(Input::new(&self.proxy_input)),
                ),
        );

        col = col.child(toggle_row(
            "ipv4-only",
            t("Prefer IPv4 only"),
            Some(t("Avoid IPv6 routing issues on some ISPs")),
            s.ipv4_only,
            cx,
            {
                let sp = sp.clone();
                move |on, _, cx| {
                    store::update_settings(|s| s.ipv4_only = on);
                    notify_settings_page(&sp, cx);
                }
            },
        ));

        col = col.child(toggle_row(
            "auto-reconnect",
            t("Auto-reconnect on network drop"),
            None,
            s.auto_reconnect,
            cx,
            {
                let sp = sp.clone();
                move |on, _, cx| {
                    store::update_settings(|s| s.auto_reconnect = on);
                    notify_settings_page(&sp, cx);
                }
            },
        ));

        col = col.child(setting_row(
            t("Stream timeout (seconds)"),
            None,
            div().w(px(120.)).child(Input::new(&self.timeout_input)),
            cx,
        ));

        // UDPxy server for ISP UDP/RTP multicast
        col = col.child(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .p_4()
                .rounded(p.layout.card_radius)
                .bg(p.surface)
                .border_1()
                .border_color(p.border)
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.text)
                        .child(t("UDPxy server").to_string()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(p.text2)
                        .child(
                            t("Rewrite udp:// and rtp:// multicast channels through a router UDPxy server")
                                .to_string(),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .child(Input::new(&self.udpxy_input)),
                ),
        );

        // AceStream Engine bridge settings
        let ace_badge = match self.acestream_found {
            Some(true) => (t("Installed"), p.status_live),
            Some(false) => (t("Not found"), p.accent_4k),
            None => ("…", p.text3),
        };
        col = col.child(
            div()
                .flex()
                .flex_col()
                .gap_3()
                .p_4()
                .rounded(p.layout.card_radius)
                .bg(p.surface)
                .border_1()
                .border_color(p.border)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(p.text)
                                .child(t("AceStream Engine").to_string()),
                        )
                        .child(
                            div()
                                .font_family(MONO_FONT)
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(ace_badge.1)
                                .child(ace_badge.0.to_string()),
                        ),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(p.text2)
                        .child(
                            t("HTTP address of your local or LAN AceStream Engine (default http://127.0.0.1:6878)")
                                .to_string(),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .child(Input::new(&self.acestream_url_input)),
                )
                .child(
                    div()
                        .w_full()
                        .child(Input::new(&self.acestream_path_input)),
                ),
        );

        col = col.child(toggle_row(
            "acestream-autostart",
            t("Auto-start local AceStream Engine"),
            Some(t(
                "Automatically launch local ace_engine in the background when opening an AceStream channel",
            )),
            s.acestream_autostart,
            cx,
            {
                let sp = sp.clone();
                move |on, _, cx| {
                    store::update_settings(|s| s.acestream_autostart = on);
                    notify_settings_page(&sp, cx);
                }
            },
        ));

        // Linux display server selector
        let display_opts = [("auto", "Auto"), ("wayland", "Wayland"), ("x11", "X11")];
        col = col.child(setting_row(
            t("Display server (Linux)"),
            None,
            div()
                .flex()
                .gap_2()
                .children(display_opts.into_iter().map(|(val, lbl)| {
                    let active = s.display_server == val;
                    let sp = sp.clone();
                    choice_btn(
                        SharedString::from(format!("ds-{val}")),
                        t(lbl),
                        active,
                        cx,
                        move |_, cx| {
                            store::update_settings(|s| s.display_server = val.into());
                            notify_settings_page(&sp, cx);
                        },
                    )
                })),
            cx,
        ));

        col
    }

    fn render_data(&self, cx: &mut Context<Self>) -> Div {
        let p = pal(cx);
        let dir = store::data_dir();
        let dir_str = dir.to_string_lossy().into_owned();
        let dir_open = dir.clone();
        let src_dir = store::sources_store_dir();
        let src_dir_str = src_dir.to_string_lossy().into_owned();
        let src_dir_open = src_dir.clone();
        let portable = store::is_portable();
        let mpv_ready = mpv::available();

        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .p_4()
                    .rounded(p.layout.card_radius)
                    .bg(p.surface)
                    .border_1()
                    .border_color(p.border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_4()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(p.text)
                                    .child(t("Data directory").to_string()),
                            )
                            .child(
                                div()
                                    .font_family(MONO_FONT)
                                    .text_xs()
                                    .text_color(p.text2)
                                    .truncate()
                                    .child(dir_str),
                            ),
                    )
                    .child(
                        pill("open-data-dir", Some("folder-open"), "Open folder", cx).on_click(
                            move |_, _, _| {
                                let _ = open::that_detached(&dir_open);
                            },
                        ),
                    ),
            )
            .child(
                div()
                    .p_4()
                    .rounded(p.layout.card_radius)
                    .bg(p.surface)
                    .border_1()
                    .border_color(p.border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_4()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(p.text)
                                    .child(t("Managed sources folder (Playlists & EPG)").to_string()),
                            )
                            .child(
                                div()
                                    .font_family(MONO_FONT)
                                    .text_xs()
                                    .text_color(p.text2)
                                    .truncate()
                                    .child(src_dir_str),
                            ),
                    )
                    .child(
                        pill("open-src-store-dir", Some("folder-open"), "Open folder", cx)
                            .on_click(move |_, _, _| {
                                let _ = open::that_detached(&src_dir_open);
                            }),
                    ),
            )
            .child(
                div()
                    .p_4()
                    .rounded(p.layout.card_radius)
                    .bg(p.surface)
                    .border_1()
                    .border_color(p.border)
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.text)
                            .child(t("Portable mode").to_string()),
                    )
                    .child(div().text_xs().text_color(p.text2).child(
                        t(if portable {
                            "Active (streamtv.portable found beside executable)"
                        } else {
                            "Inactive (create an empty streamtv.portable file beside the executable to enable)"
                        })
                        .to_string(),
                    )),
            )
            .child(
                div()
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
                            .gap_0p5()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(p.text)
                                    .child(t("Backup & Restore").to_string()),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(p.text2)
                                    .child(
                                        t("Export or restore all playlists, EPG sources, favorites, custom lists, hidden groups, and settings.")
                                            .to_string(),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .child(small_btn("bk-export-json", t("Export Backup (JSON)"), cx, |_, cx| {
                                let dir = store::data_dir();
                                let rx = cx.prompt_for_new_path(&dir, Some("streamtv-backup.json"));
                                cx.spawn(async move |cx| {
                                    if let Ok(Ok(Some(path))) = rx.await {
                                        let p_str = path.to_string_lossy().into_owned();
                                        let res = blocking(move || {
                                            crate::iptv::backup::export_json_file(&path)
                                        })
                                        .await;
                                        cx.update(|cx| match res {
                                            Ok(()) => toast(cx, tf!("Backup exported to {0}", p_str)),
                                            Err(e) => toast(cx, tf!("Backup failed: {0}", e)),
                                        });
                                    }
                                })
                                .detach();
                            }))
                            .child(small_btn("bk-import-json", t("Import Backup (JSON)"), cx, {
                                let settings_entity = cx.entity().downgrade();
                                move |window, cx| {
                                    let win = window.window_handle();
                                    let settings_entity = settings_entity.clone();
                                    let rx = cx.prompt_for_paths(PathPromptOptions {
                                        files: true,
                                        directories: false,
                                        multiple: false,
                                        prompt: Some(t("Import StreamTV JSON backup").into()),
                                    });
                                    cx.spawn(async move |cx| {
                                        if let Ok(Ok(Some(paths))) = rx.await
                                            && let Some(path) = paths.into_iter().next()
                                        {
                                            let res = blocking(move || {
                                                crate::iptv::backup::import_json_file(&path)
                                            })
                                            .await;
                                            cx.update(|cx| match res {
                                                Ok(sum) => {
                                                    crate::i18n::apply_component_locale();
                                                    let _ = win.update(cx, |_, window, cx| {
                                                        apply_theme(Some(window), cx);
                                                        app_icon::apply_with_window(Some(window), cx);
                                                        if let Some(sp) = settings_entity.upgrade() {
                                                            sp.update(cx, |p, cx| {
                                                                p.sync_inputs_from_settings(window, cx);
                                                            });
                                                        }
                                                    });
                                                    player_ctrl::player(cx)
                                                        .update(cx, |pl, _| pl.apply_settings());
                                                    toast(
                                                        cx,
                                                        tf!(
                                                            "Restored {0} playlists, {1} EPG sources, {2} channel states, {3} lists",
                                                            sum.sources,
                                                            sum.epg_sources,
                                                            sum.channel_states,
                                                            sum.favorite_lists
                                                        ),
                                                    );
                                                    crate::ui::app::notify_catalog_changed(cx);
                                                    cx.refresh_windows();
                                                }
                                                Err(e) => toast(cx, tf!("Restore failed: {0}", e)),
                                            });
                                        }
                                    })
                                    .detach();
                                }
                            }))
                            .child(small_btn("bk-export-m3u", t("Export M3U8"), cx, |_, cx| {
                                let dir = store::data_dir();
                                let rx = cx.prompt_for_new_path(&dir, Some("streamtv-channels.m3u8"));
                                cx.spawn(async move |cx| {
                                    if let Ok(Ok(Some(path))) = rx.await {
                                        let res = blocking(move || {
                                            crate::iptv::backup::export_m3u8_file(&path, false)
                                        })
                                        .await;
                                        cx.update(|cx| match res {
                                            Ok(n) => toast(cx, tf!("Exported {0} channels to M3U8", n)),
                                            Err(e) => toast(cx, tf!("Export failed: {0}", e)),
                                        });
                                    }
                                })
                                .detach();
                            }))
                            .child(small_btn("bk-export-fav-m3u", t("Export Favorites M3U8"), cx, |_, cx| {
                                let dir = store::data_dir();
                                let rx = cx.prompt_for_new_path(&dir, Some("streamtv-favorites.m3u8"));
                                cx.spawn(async move |cx| {
                                    if let Ok(Ok(Some(path))) = rx.await {
                                        let res = blocking(move || {
                                            crate::iptv::backup::export_m3u8_file(&path, true)
                                        })
                                        .await;
                                        cx.update(|cx| match res {
                                            Ok(n) => toast(cx, tf!("Exported {0} channels to M3U8", n)),
                                            Err(e) => toast(cx, tf!("Export failed: {0}", e)),
                                        });
                                    }
                                })
                                .detach();
                            })),
                    ),
            )
            .child(
                div()
                    .p_4()
                    .rounded(p.layout.card_radius)
                    .bg(p.surface)
                    .border_1()
                    .border_color(p.border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.text)
                            .child(t("libmpv engine").to_string()),
                    )
                    .child(
                        div()
                            .font_family(MONO_FONT)
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if mpv_ready {
                                p.status_live
                            } else {
                                p.status_rec
                            })
                            .child(
                                t(if mpv_ready { "Ready" } else { "Unavailable" }).to_string(),
                            ),
                    ),
            )
    }
}

impl Render for SettingsPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = pal(cx);
        let s = store::settings_snapshot();
        let nav_item_r = if p.preset == UiPreset::Glass {
            px(10.)
        } else {
            p.layout.card_radius
        };

        let nav = div()
            .w(px(232.))
            .flex_none()
            .h_full()
            .bg(p.surface)
            .border_r_1()
            .border_color(p.border)
            .when(p.preset == UiPreset::Glass, |d| d.rounded_l(px(15.)))
            .when(p.preset == UiPreset::Tiling, |d| d.rounded_l(px(4.5)))
            .px_3()
            .py_4()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .px_3()
                    .pb_2()
                    .when(p.preset == UiPreset::Tiling, |d| d.font_family(MONO_FONT))
                    .text_size(px(11.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.text3)
                    .child(t("Settings").to_uppercase()),
            )
            .children(SECTIONS.iter().copied().map(|(sec, title, ic)| {
                let active = self.section == sec;
                div()
                    .id(SharedString::from(format!("sec-{title}")))
                    .flex()
                    .items_center()
                    .gap_2p5()
                    .px_3()
                    .py_2()
                    .rounded(nav_item_r)
                    .border_1()
                    .cursor_pointer()
                    .text_size(px(12.5))
                    .font_weight(if active {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::MEDIUM
                    })
                    .when(active, |d| {
                        d.bg(p.accent.opacity(0.14))
                            .border_color(p.border_active)
                            .text_color(p.text)
                    })
                    .when(!active, |d| {
                        d.border_color(transparent_black())
                            .text_color(p.text2)
                            .hover(move |st| st.bg(p.hover).text_color(p.text))
                    })
                    .child(icon(ic).size_4().text_color(if active { p.accent } else { p.text2 }))
                    .child(t(title).to_string())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.section = sec;
                        this.recording = None;
                        cx.notify();
                    }))
            }));

        let heading = SECTIONS
            .iter()
            .find(|(sec, _, _)| *sec == self.section)
            .map(|(_, title, _)| t(title))
            .unwrap_or("");

        let body = match self.section {
            Section::Appearance => self.render_appearance(&s, cx),
            Section::Player => self.render_player(&s, cx),
            Section::Shortcuts => self.render_shortcuts(&s, cx),
            Section::Network => self.render_network(&s, cx),
            Section::Data => self.render_data(cx),
        };

        div()
            .id("settings-page")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .size_full()
            .flex()
            .child(nav)
            .child(
                div().flex_1().h_full().min_w_0().child(
                    page_scroll("settings-scroll", &self.scroll)
                        .flex_col()
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .justify_center()
                                .child(
                                    div()
                                        .w_full()
                                        .max_w(px(860.))
                                        .p_6()
                                        .flex()
                                        .flex_col()
                                        .gap_5()
                                        .child(section_title(heading.to_string(), cx))
                                        .child(body),
                                ),
                        ),
                ),
            )
    }
}

fn notify_settings_page(sp: &WeakEntity<SettingsPage>, cx: &mut App) {
    if let Some(page) = sp.upgrade() {
        page.update(cx, |_, cx| cx.notify());
    }
}

fn setting_row(
    title: &str,
    subtitle: Option<&str>,
    control: impl IntoElement,
    cx: &App,
) -> Div {
    let p = pal(cx);
    div()
        .p_4()
        .rounded(p.layout.card_radius)
        .bg(p.surface)
        .border_1()
        .border_color(p.border)
        .flex()
        .items_center()
        .justify_between()
        .gap_4()
        .child(
            div()
                .flex()
                .flex_col()
                .gap_0p5()
                .min_w_0()
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.text)
                        .child(title.to_string()),
                )
                .when_some(subtitle, |d, sub| {
                    d.child(
                        div()
                            .text_size(px(11.5))
                            .text_color(p.text2)
                            .child(sub.to_string()),
                    )
                }),
        )
        .child(control)
}

fn toggle_row(
    id: &'static str,
    title: &str,
    subtitle: Option<&str>,
    on: bool,
    cx: &App,
    on_toggle: impl Fn(bool, &mut Window, &mut App) + 'static,
) -> Div {
    let p = pal(cx);
    let sw = div()
        .id(id)
        .relative()
        .w(px(40.))
        .h(px(22.))
        .rounded_full()
        .cursor_pointer()
        .bg(if on { p.accent } else { p.hover })
        .child(motion::switch_knob(id, on))
        .on_click(move |_, window, cx| on_toggle(!on, window, cx));
    setting_row(title, subtitle, sw, cx)
}

fn choice_btn(
    id: impl Into<ElementId>,
    label: &str,
    active: bool,
    cx: &App,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let p = pal(cx);
    div()
        .id(id.into())
        .px(px(10.))
        .py(px(5.))
        .rounded(p.layout.btn_radius)
        .border_1()
        .text_size(px(12.))
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .when(active, |d| {
            d.bg(p.accent.opacity(0.15))
                .border_color(p.border_active)
                .text_color(p.accent)
        })
        .when(!active, |d| {
            d.bg(p.surface2)
                .border_color(p.border)
                .text_color(p.text2)
                .hover(move |st| {
                    st.bg(p.hover)
                        .border_color(p.border_strong)
                        .text_color(p.text)
                })
        })
        .child(label.to_string())
        .on_click(move |_, window, cx| on_click(window, cx))
}

fn small_btn(
    id: impl Into<ElementId>,
    label: &str,
    cx: &App,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let p = pal(cx);
    div()
        .id(id.into())
        .px(px(10.))
        .py(px(4.))
        .rounded(p.layout.btn_radius)
        .bg(p.surface2)
        .border_1()
        .border_color(p.border)
        .hover(move |st| st.bg(p.hover).border_color(p.border_strong))
        .text_size(px(12.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(p.text)
        .cursor_pointer()
        .child(label.to_string())
        .on_click(move |_, window, cx| on_click(window, cx))
}

