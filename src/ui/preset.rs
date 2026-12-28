//! Centralized UI Preset definitions and visual/layout tokens for runtime theme switching.
//! Keeps all business logic untouched while allowing instant switching between:
//! - Concept 1: Obsidian Native (Zed-inspired desktop default)
//! - Concept 2: Flat Glassmorphism (Adaptive ambient floating glass)
//! - Concept 4: Soft Matte / Linear (Flat graphite + horizontal bottom EPG timeline)
//! - Concept 5: Tiling Minimal (Borderless Linux Tiling WM with Catppuccin / Tokyo Night)
use crate::store::CustomColors;
use gpui_kit::*;
use serde::{Deserialize, Serialize};

/// Built-in community color schemes that populate `CustomColors` in 1 click.
#[derive(Clone, Copy, Debug)]
pub struct ColorScheme {
    pub id: &'static str,
    pub name: &'static str,
    pub bg: u32,
    pub surface: u32,
    pub surface2: u32,
    pub border: u32,
    pub text: u32,
    pub accent: u32,
}

impl ColorScheme {
    pub fn to_custom_colors(self) -> CustomColors {
        CustomColors {
            bg: Some(self.bg),
            surface: Some(self.surface),
            surface2: Some(self.surface2),
            border: Some(self.border),
            text: Some(self.text),
            accent: Some(self.accent),
        }
    }

    pub fn matches(&self, c: &CustomColors) -> bool {
        c.bg == Some(self.bg)
            && c.surface == Some(self.surface)
            && c.surface2 == Some(self.surface2)
            && c.border == Some(self.border)
            && c.text == Some(self.text)
            && c.accent == Some(self.accent)
    }
}

pub const COLOR_SCHEMES: &[ColorScheme] = &[
    ColorScheme {
        id: "nord",
        name: "Nord",
        bg: 0x242933,
        surface: 0x2E3440,
        surface2: 0x3B4252,
        border: 0x434C5E,
        text: 0xECEFF4,
        accent: 0x88C0D0,
    },
    ColorScheme {
        id: "dracula",
        name: "Dracula",
        bg: 0x1E1F29,
        surface: 0x282A36,
        surface2: 0x343746,
        border: 0x44475A,
        text: 0xF8F8F2,
        accent: 0xBD93F9,
    },
    ColorScheme {
        id: "gruvbox",
        name: "Gruvbox",
        bg: 0x1D2021,
        surface: 0x282828,
        surface2: 0x3C3836,
        border: 0x504945,
        text: 0xEBDBB2,
        accent: 0xFE8019,
    },
    ColorScheme {
        id: "rose-pine",
        name: "Rosé Pine",
        bg: 0x191724,
        surface: 0x1F1D2E,
        surface2: 0x26233A,
        border: 0x403D52,
        text: 0xE0DEF4,
        accent: 0xEBBCBA,
    },
    ColorScheme {
        id: "one-dark",
        name: "One Dark",
        bg: 0x1E2127,
        surface: 0x282C34,
        surface2: 0x323842,
        border: 0x3E4451,
        text: 0xABB2BF,
        accent: 0x61AFEF,
    },
    ColorScheme {
        id: "solarized",
        name: "Solarized",
        bg: 0x002028,
        surface: 0x002B36,
        surface2: 0x073642,
        border: 0x1B4B57,
        text: 0xEEE8D5,
        accent: 0x2AA198,
    },
];

/// Portable JSON schema for exporting and importing custom StreamTV UI layouts & color themes.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ThemeExportFile {
    pub version: u32,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub ui_preset: Option<String>,
    #[serde(default)]
    pub glass_tint: Option<String>,
    #[serde(default)]
    pub tiling_palette: Option<String>,
    pub colors: CustomColors,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UiPreset {
    #[default]
    Obsidian,
    Glass,
    Matte,
    Tiling,
}

impl UiPreset {
    pub const ALL: &[Self] = &[Self::Obsidian, Self::Glass, Self::Matte, Self::Tiling];

    pub fn from_id(id: &str) -> Self {
        match id.trim().to_ascii_lowercase().as_str() {
            "glass" => Self::Glass,
            "matte" => Self::Matte,
            "tiling" => Self::Tiling,
            _ => Self::Obsidian,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::Obsidian => "obsidian",
            Self::Glass => "glass",
            Self::Matte => "matte",
            Self::Tiling => "tiling",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Obsidian => "Obsidian Native",
            Self::Glass => "Flat Glass",
            Self::Matte => "Soft Matte",
            Self::Tiling => "Tiling Minimal",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::Obsidian => "Obsidian",
            Self::Glass => "Glass",
            Self::Matte => "Matte",
            Self::Tiling => "Tiling",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Obsidian => Self::Glass,
            Self::Glass => Self::Matte,
            Self::Matte => Self::Tiling,
            Self::Tiling => Self::Obsidian,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GlassTint {
    #[default]
    Adaptive,
    Obsidian,
    Midnight,
}

impl GlassTint {
    pub const ALL: &[Self] = &[Self::Adaptive, Self::Obsidian, Self::Midnight];

    pub fn from_id(id: &str) -> Self {
        match id.trim().to_ascii_lowercase().as_str() {
            "obsidian" => Self::Obsidian,
            "midnight" => Self::Midnight,
            _ => Self::Adaptive,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::Adaptive => "adaptive",
            Self::Obsidian => "obsidian",
            Self::Midnight => "midnight",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Adaptive => "Adaptive",
            Self::Obsidian => "Obsidian",
            Self::Midnight => "Midnight",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TilingPalette {
    #[default]
    Catppuccin,
    TokyoNight,
}

impl TilingPalette {
    pub const ALL: &[Self] = &[Self::Catppuccin, Self::TokyoNight];

    pub fn from_id(id: &str) -> Self {
        match id.trim().to_ascii_lowercase().as_str() {
            "tokyo" | "tokyonight" | "tokyo_night" => Self::TokyoNight,
            _ => Self::Catppuccin,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::Catppuccin => "catppuccin",
            Self::TokyoNight => "tokyo",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Catppuccin => "Catppuccin",
            Self::TokyoNight => "Tokyo Night",
        }
    }
}

/// Geometry and layout metrics driven by the active `UiPreset`.
#[derive(Clone, Copy, Debug)]
#[allow(dead_code)]
pub struct PresetLayout {
    pub titlebar_h: Pixels,
    pub sidebar_w: Pixels,
    pub epg_w: Pixels,
    pub epg_bottom_h: Pixels,
    pub panel_radius: Pixels,
    pub card_radius: Pixels,
    pub btn_radius: Pixels,
    pub hud_radius: Pixels,
    pub pane_gap: Pixels,
    pub floating_glass: bool,
    pub epg_bottom_timeline: bool,
    pub tiling_wm: bool,
}

impl PresetLayout {
    pub fn for_preset(preset: UiPreset) -> Self {
        match preset {
            UiPreset::Obsidian => Self {
                titlebar_h: px(40.),
                sidebar_w: px(290.),
                epg_w: px(310.),
                epg_bottom_h: px(0.),
                panel_radius: px(0.),
                card_radius: px(8.),
                btn_radius: px(6.),
                hud_radius: px(10.),
                pane_gap: px(0.),
                floating_glass: false,
                epg_bottom_timeline: false,
                tiling_wm: false,
            },
            UiPreset::Glass => Self {
                titlebar_h: px(48.),
                sidebar_w: px(296.),
                epg_w: px(310.),
                epg_bottom_h: px(0.),
                panel_radius: px(16.),
                card_radius: px(12.),
                btn_radius: px(9999.),
                hud_radius: px(16.),
                pane_gap: px(12.),
                floating_glass: true,
                epg_bottom_timeline: false,
                tiling_wm: false,
            },
            UiPreset::Matte => Self {
                titlebar_h: px(40.),
                sidebar_w: px(250.),
                epg_w: px(0.),
                epg_bottom_h: px(205.),
                panel_radius: px(0.),
                card_radius: px(6.),
                btn_radius: px(6.),
                hud_radius: px(8.),
                pane_gap: px(0.),
                floating_glass: false,
                epg_bottom_timeline: true,
                tiling_wm: false,
            },
            UiPreset::Tiling => Self {
                titlebar_h: px(32.),
                sidebar_w: px(280.),
                epg_w: px(280.),
                epg_bottom_h: px(0.),
                panel_radius: px(6.),
                card_radius: px(6.),
                btn_radius: px(6.),
                hud_radius: px(6.),
                pane_gap: px(8.),
                floating_glass: false,
                epg_bottom_timeline: false,
                tiling_wm: true,
            },
        }
    }
}

