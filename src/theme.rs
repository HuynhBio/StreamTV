//! Custom theme & transparency engine (inspired by Stream-Tube-Desktop):
//! 10 customizable UI color slots (#RRGGBB / #RRGGBBAA), global + 4-layer independent
//! opacity control (0%–100%), curated swatches, and portable JSON export/import.
use gpui_kit::{Hsla, hsla};
use serde::{Deserialize, Serialize};
use std::path::Path;

pub const THEME_FORMAT: &str = "streamtv-theme";
pub const THEME_VERSION: u32 = 2;

pub const BG_OPACITY_MIN: f32 = 0.0;
pub const BG_OPACITY_MAX: f32 = 1.0;

pub fn clamp_bg_opacity(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(BG_OPACITY_MIN, BG_OPACITY_MAX)
    } else {
        1.0
    }
}

/// Customizable UI color tokens mapped directly onto [`crate::ui::Pal`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ThemeSlot {
    Bg,
    Surface,
    Surface2,
    Hud,
    Border,
    BorderStrong,
    Text,
    Text2,
    Text3,
    Accent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemeSlotGroup {
    Surfaces,
    Borders,
    Text,
    Accents,
}

impl ThemeSlotGroup {
    pub const ALL: &'static [Self] = &[
        Self::Surfaces,
        Self::Borders,
        Self::Text,
        Self::Accents,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Surfaces => "Backgrounds & surfaces",
            Self::Borders => "Borders & dividers",
            Self::Text => "Text & icons",
            Self::Accents => "Accents & highlights",
        }
    }
}

impl ThemeSlot {
    pub const ALL: &'static [Self] = &[
        Self::Bg,
        Self::Surface,
        Self::Surface2,
        Self::Hud,
        Self::Border,
        Self::BorderStrong,
        Self::Text,
        Self::Text2,
        Self::Text3,
        Self::Accent,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Self::Bg => "bg",
            Self::Surface => "surface",
            Self::Surface2 => "surface2",
            Self::Hud => "hud",
            Self::Border => "border",
            Self::BorderStrong => "border_strong",
            Self::Text => "text",
            Self::Text2 => "text2",
            Self::Text3 => "text3",
            Self::Accent => "accent",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Bg => "Page background",
            Self::Surface => "Topbar & sidebar",
            Self::Surface2 => "Cards & controls",
            Self::Hud => "Player HUD & overlays",
            Self::Border => "Subtle borders",
            Self::BorderStrong => "Strong borders",
            Self::Text => "Primary text",
            Self::Text2 => "Secondary text",
            Self::Text3 => "Muted text & hints",
            Self::Accent => "Accent color",
        }
    }

    pub fn group(self) -> ThemeSlotGroup {
        match self {
            Self::Bg | Self::Surface | Self::Surface2 | Self::Hud => ThemeSlotGroup::Surfaces,
            Self::Border | Self::BorderStrong => ThemeSlotGroup::Borders,
            Self::Text | Self::Text2 | Self::Text3 => ThemeSlotGroup::Text,
            Self::Accent => ThemeSlotGroup::Accents,
        }
    }

    pub fn get(self, colors: &ThemeColors) -> Option<&str> {
        match self {
            Self::Bg => colors.bg.as_deref(),
            Self::Surface => colors.surface.as_deref(),
            Self::Surface2 => colors.surface2.as_deref(),
            Self::Hud => colors.hud.as_deref(),
            Self::Border => colors.border.as_deref(),
            Self::BorderStrong => colors.border_strong.as_deref(),
            Self::Text => colors.text.as_deref(),
            Self::Text2 => colors.text2.as_deref(),
            Self::Text3 => colors.text3.as_deref(),
            Self::Accent => colors.accent.as_deref(),
        }
    }

    pub fn set(self, colors: &mut ThemeColors, value: Option<String>) {
        match self {
            Self::Bg => colors.bg = value,
            Self::Surface => colors.surface = value,
            Self::Surface2 => colors.surface2 = value,
            Self::Hud => colors.hud = value,
            Self::Border => colors.border = value,
            Self::BorderStrong => colors.border_strong = value,
            Self::Text => colors.text = value,
            Self::Text2 => colors.text2 = value,
            Self::Text3 => colors.text3 = value,
            Self::Accent => colors.accent = value,
        }
    }
}

/// Optional hex color overrides (`#RRGGBB` or `#RRGGBBAA`) for each UI surface/token.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ThemeColors {
    pub bg: Option<String>,
    pub surface: Option<String>,
    pub surface2: Option<String>,
    pub hud: Option<String>,
    pub border: Option<String>,
    pub border_strong: Option<String>,
    pub text: Option<String>,
    pub text2: Option<String>,
    pub text3: Option<String>,
    pub accent: Option<String>,
}

impl ThemeColors {
    pub fn is_empty(&self) -> bool {
        ThemeSlot::ALL.iter().all(|&s| s.get(self).is_none())
    }

    pub fn from_legacy(c: &crate::store::CustomColors) -> Self {
        let fmt = |v: Option<u32>| v.map(crate::store::format_hex_color);
        Self {
            bg: fmt(c.bg),
            surface: fmt(c.surface),
            surface2: fmt(c.surface2),
            hud: None,
            border: fmt(c.border),
            border_strong: None,
            text: fmt(c.text),
            text2: None,
            text3: None,
            accent: fmt(c.accent),
        }
    }

    pub fn validate_and_normalize(&mut self) -> anyhow::Result<()> {
        for &slot in ThemeSlot::ALL {
            if let Some(raw) = slot.get(self).map(str::to_string) {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    slot.set(self, None);
                } else {
                    let (r, g, b, a) = parse_hex_rgba(trimmed).ok_or_else(|| {
                        anyhow::anyhow!("Invalid hex color for {}: {}", slot.key(), raw)
                    })?;
                    slot.set(self, Some(format_hex_rgba(r, g, b, a)));
                }
            }
        }
        Ok(())
    }
}

/// The 4 background/surface layers that support independent opacity control (`0%`–`100%`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OpacityLayer {
    Bg,
    Surface,
    Surface2,
    Hud,
}

impl OpacityLayer {
    pub const ALL: &'static [Self] = &[Self::Bg, Self::Surface, Self::Surface2, Self::Hud];

    pub fn index(self) -> usize {
        match self {
            Self::Bg => 0,
            Self::Surface => 1,
            Self::Surface2 => 2,
            Self::Hud => 3,
        }
    }

    pub fn key(self) -> &'static str {
        self.slot().key()
    }

    pub fn label(self) -> &'static str {
        self.slot().label()
    }

    pub fn slot(self) -> ThemeSlot {
        match self {
            Self::Bg => ThemeSlot::Bg,
            Self::Surface => ThemeSlot::Surface,
            Self::Surface2 => ThemeSlot::Surface2,
            Self::Hud => ThemeSlot::Hud,
        }
    }

    pub fn from_slot(slot: ThemeSlot) -> Option<Self> {
        match slot {
            ThemeSlot::Bg => Some(Self::Bg),
            ThemeSlot::Surface => Some(Self::Surface),
            ThemeSlot::Surface2 => Some(Self::Surface2),
            ThemeSlot::Hud => Some(Self::Hud),
            _ => None,
        }
    }

    pub fn get(self, layers: &LayerOpacity) -> Option<f32> {
        match self {
            Self::Bg => layers.bg,
            Self::Surface => layers.surface,
            Self::Surface2 => layers.surface2,
            Self::Hud => layers.hud,
        }
    }

    pub fn set(self, layers: &mut LayerOpacity, value: Option<f32>) {
        let v = value.map(clamp_bg_opacity);
        match self {
            Self::Bg => layers.bg = v,
            Self::Surface => layers.surface = v,
            Self::Surface2 => layers.surface2 = v,
            Self::Hud => layers.hud = v,
        }
    }
}

/// Optional per-layer opacity overrides (`0.0..=1.0`). `None` inherits from global `background_opacity`
/// (or the preset's built-in overlay opacity for `hud`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LayerOpacity {
    pub bg: Option<f32>,
    pub surface: Option<f32>,
    pub surface2: Option<f32>,
    pub hud: Option<f32>,
}

impl LayerOpacity {
    pub fn clamped(self) -> Self {
        Self {
            bg: self.bg.map(clamp_bg_opacity),
            surface: self.surface.map(clamp_bg_opacity),
            surface2: self.surface2.map(clamp_bg_opacity),
            hud: self.hud.map(clamp_bg_opacity),
        }
    }

    pub fn any_custom(self) -> bool {
        self.bg.is_some()
            || self.surface.is_some()
            || self.surface2.is_some()
            || self.hud.is_some()
    }
}

/// Curated 28-color quick swatch palette (neutrals + warm + vivid accents).
pub const CURATED_SWATCHES: &[u32] = &[
    // Deep & dark neutrals
    0x050507, 0x090B0E, 0x11141A, 0x171B24, 0x1F2532, 0x2A3140, 0x3F485C,
    // Light & warm neutrals
    0xFFFFFF, 0xF4F5F7, 0xE2E8F0, 0xF6F3EE, 0x1B1815, 0x94A3B8, 0x475569,
    // Vivid accents & status colors
    0xEF4444, 0xF43F5E, 0xEC4899, 0xD946EF, 0xA855F7, 0x8B5CF6, 0x6366F1,
    0x38BDF8, 0x06B6D4, 0x14B8A6, 0x10B981, 0x22C55E, 0xF59E0B, 0xF97316,
];

/// Portable JSON envelope for exporting/importing StreamTV custom layouts & color themes.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ThemeExportV2 {
    pub format: String,
    pub version: u32,
    pub name: String,
    #[serde(default)]
    pub ui_preset: Option<String>,
    #[serde(default)]
    pub glass_tint: Option<String>,
    #[serde(default)]
    pub tiling_palette: Option<String>,
    #[serde(default)]
    pub background_opacity: Option<f32>,
    #[serde(default)]
    pub layer_opacity: LayerOpacity,
    #[serde(default)]
    pub theme_colors: ThemeColors,
}

/// Parses `#RGB`, `#RGBA`, `#RRGGBB`, or `#RRGGBBAA` (with or without leading `#`).
pub fn parse_hex_rgba(input: &str) -> Option<(u8, u8, u8, u8)> {
    let s = input.trim().strip_prefix('#').unwrap_or(input.trim());
    let hex_nibble = |b: u8| -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            b'A'..=b'F' => Some(b - b'A' + 10),
            _ => None,
        }
    };
    let bytes = s.as_bytes();
    match bytes.len() {
        3 => {
            let r = hex_nibble(bytes[0])?;
            let g = hex_nibble(bytes[1])?;
            let b = hex_nibble(bytes[2])?;
            Some((r * 17, g * 17, b * 17, 255))
        }
        4 => {
            let r = hex_nibble(bytes[0])?;
            let g = hex_nibble(bytes[1])?;
            let b = hex_nibble(bytes[2])?;
            let a = hex_nibble(bytes[3])?;
            Some((r * 17, g * 17, b * 17, a * 17))
        }
        6 => {
            let r = (hex_nibble(bytes[0])? << 4) | hex_nibble(bytes[1])?;
            let g = (hex_nibble(bytes[2])? << 4) | hex_nibble(bytes[3])?;
            let b = (hex_nibble(bytes[4])? << 4) | hex_nibble(bytes[5])?;
            Some((r, g, b, 255))
        }
        8 => {
            let r = (hex_nibble(bytes[0])? << 4) | hex_nibble(bytes[1])?;
            let g = (hex_nibble(bytes[2])? << 4) | hex_nibble(bytes[3])?;
            let b = (hex_nibble(bytes[4])? << 4) | hex_nibble(bytes[5])?;
            let a = (hex_nibble(bytes[6])? << 4) | hex_nibble(bytes[7])?;
            Some((r, g, b, a))
        }
        _ => None,
    }
}

/// Formats RGBA8 as `#RRGGBB` (when fully opaque) or `#RRGGBBAA`.
pub fn format_hex_rgba(r: u8, g: u8, b: u8, a: u8) -> String {
    if a == 255 {
        format!("#{r:02X}{g:02X}{b:02X}")
    } else {
        format!("#{r:02X}{g:02X}{b:02X}{a:02X}")
    }
}

pub fn rgba8_to_hsla(r: u8, g: u8, b: u8, a: u8) -> Hsla {
    let rf = f32::from(r) / 255.0;
    let gf = f32::from(g) / 255.0;
    let bf = f32::from(b) / 255.0;
    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let l = (max + min) * 0.5;
    let d = max - min;
    let (h, s) = if d.abs() < 1e-6 {
        (0.0, 0.0)
    } else {
        let s = if l > 0.5 {
            d / (2.0 - max - min)
        } else {
            d / (max + min)
        };
        let mut h = if (max - rf).abs() < 1e-6 {
            (gf - bf) / d + if gf < bf { 6.0 } else { 0.0 }
        } else if (max - gf).abs() < 1e-6 {
            (bf - rf) / d + 2.0
        } else {
            (rf - gf) / d + 4.0
        };
        h /= 6.0;
        (h.rem_euclid(1.0), s.clamp(0.0, 1.0))
    };
    hsla(h, s, l.clamp(0.0, 1.0), (f32::from(a) / 255.0).clamp(0.0, 1.0))
}

pub fn hsla_to_rgba8(c: Hsla) -> (u8, u8, u8, u8) {
    let h = c.h.rem_euclid(1.0);
    let s = c.s.clamp(0.0, 1.0);
    let l = c.l.clamp(0.0, 1.0);
    let a = c.a.clamp(0.0, 1.0);

    let (r, g, b) = if s.abs() < 1e-6 {
        (l, l, l)
    } else {
        let q = if l < 0.5 { l * (1.0 + s) } else { l + s - l * s };
        let p = 2.0 * l - q;
        let hue2rgb = |mut t: f32| {
            if t < 0.0 {
                t += 1.0;
            }
            if t > 1.0 {
                t -= 1.0;
            }
            if t < 1.0 / 6.0 {
                p + (q - p) * 6.0 * t
            } else if t < 0.5 {
                q
            } else if t < 2.0 / 3.0 {
                p + (q - p) * (2.0 / 3.0 - t) * 6.0
            } else {
                p
            }
        };
        (hue2rgb(h + 1.0 / 3.0), hue2rgb(h), hue2rgb(h - 1.0 / 3.0))
    };

    (
        (r.clamp(0.0, 1.0) * 255.0).round() as u8,
        (g.clamp(0.0, 1.0) * 255.0).round() as u8,
        (b.clamp(0.0, 1.0) * 255.0).round() as u8,
        (a * 255.0).round() as u8,
    )
}

pub fn hsla_to_hex_string(c: Hsla) -> String {
    let (r, g, b, a) = hsla_to_rgba8(c);
    format_hex_rgba(r, g, b, a)
}

pub fn hex_to_hsla(hex: &str) -> Option<Hsla> {
    let (r, g, b, a) = parse_hex_rgba(hex)?;
    Some(rgba8_to_hsla(r, g, b, a))
}

/// Sanitizes a theme name into a clean default export filename (`my-theme.streamtv-theme.json`).
pub fn export_filename(name: &str) -> String {
    let slug: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let slug = slug.trim_matches('-');
    let base = if slug.is_empty() { "custom-theme" } else { slug };
    format!("{base}.streamtv-theme.json")
}

/// Parses either a v2 `ThemeExportV2` envelope or a legacy v1 `ThemeExportFile` / `CustomColors`.
pub fn parse_theme_json(raw: &str) -> anyhow::Result<ThemeExportV2> {
    let val: serde_json::Value = serde_json::from_str(raw)
        .map_err(|e| anyhow::anyhow!("Invalid JSON theme file: {e}"))?;

    if val.get("theme_colors").is_some() || val.get("format").and_then(|v| v.as_str()) == Some(THEME_FORMAT) {
        let mut parsed: ThemeExportV2 = serde_json::from_value(val)
            .map_err(|e| anyhow::anyhow!("Invalid StreamTV theme file: {e}"))?;
        if let Some(op) = parsed.background_opacity {
            parsed.background_opacity = Some(clamp_bg_opacity(op));
        }
        parsed.layer_opacity = parsed.layer_opacity.clamped();
        parsed.theme_colors.validate_and_normalize()?;
        return Ok(parsed);
    }

    if let Ok(v1) = serde_json::from_value::<crate::ui::preset::ThemeExportFile>(val.clone()) {
        return Ok(ThemeExportV2 {
            format: THEME_FORMAT.into(),
            version: THEME_VERSION,
            name: v1.name,
            ui_preset: v1.ui_preset,
            glass_tint: v1.glass_tint,
            tiling_palette: v1.tiling_palette,
            background_opacity: None,
            layer_opacity: LayerOpacity::default(),
            theme_colors: ThemeColors::from_legacy(&v1.colors),
        });
    }

    if let Ok(legacy_colors) = serde_json::from_value::<crate::store::CustomColors>(val) {
        return Ok(ThemeExportV2 {
            format: THEME_FORMAT.into(),
            version: THEME_VERSION,
            name: "Custom".into(),
            ui_preset: None,
            glass_tint: None,
            tiling_palette: None,
            background_opacity: None,
            layer_opacity: LayerOpacity::default(),
            theme_colors: ThemeColors::from_legacy(&legacy_colors),
        });
    }

    anyhow::bail!("JSON file does not contain a StreamTV theme")
}

pub fn import_theme_from_path(path: &Path) -> anyhow::Result<ThemeExportV2> {
    let meta = std::fs::metadata(path)?;
    if meta.len() > 2 * 1024 * 1024 {
        anyhow::bail!("Theme file is too large (max 2 MB)");
    }
    let raw = std::fs::read_to_string(path)?;
    let mut parsed = parse_theme_json(&raw)?;
    if parsed.name.trim().is_empty() {
        parsed.name = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Custom".into());
    }
    Ok(parsed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_rgba_parsing_and_hsla_roundtrip() {
        assert_eq!(parse_hex_rgba("#abc"), Some((0xAA, 0xBB, 0xCC, 0xFF)));
        assert_eq!(parse_hex_rgba("0f84"), Some((0x00, 0xFF, 0x88, 0x44)));
        assert_eq!(parse_hex_rgba("#11141A80"), Some((0x11, 0x14, 0x1A, 0x80)));
        assert_eq!(parse_hex_rgba("#12345"), None);
        assert_eq!(format_hex_rgba(0x38, 0xBD, 0xF8, 0xFF), "#38BDF8");
        assert_eq!(format_hex_rgba(0x11, 0x14, 0x1A, 0x80), "#11141A80");

        let c = rgba8_to_hsla(0x38, 0xBD, 0xF8, 0xCC);
        let (r, g, b, a) = hsla_to_rgba8(c);
        assert!((r as i16 - 0x38).abs() <= 1);
        assert!((g as i16 - 0xBD).abs() <= 1);
        assert!((b as i16 - 0xF8).abs() <= 1);
        assert!((a as i16 - 0xCC).abs() <= 1);
    }

    #[test]
    fn theme_v2_json_roundtrips_opacity_and_rgba_colors() {
        let env = ThemeExportV2 {
            format: THEME_FORMAT.into(),
            version: THEME_VERSION,
            name: "Obsidian Glass".into(),
            ui_preset: Some("obsidian".into()),
            glass_tint: None,
            tiling_palette: None,
            background_opacity: Some(0.82),
            layer_opacity: LayerOpacity {
                bg: Some(0.70),
                surface: Some(0.88),
                ..Default::default()
            },
            theme_colors: ThemeColors {
                bg: Some("#090b0e".into()),
                accent: Some("#0fa".into()),
                border: Some("#ffffff1a".into()),
                ..Default::default()
            },
        };
        let raw = serde_json::to_string_pretty(&env).unwrap();
        let parsed = parse_theme_json(&raw).unwrap();
        assert_eq!(parsed.name, "Obsidian Glass");
        assert_eq!(parsed.background_opacity, Some(0.82));
        assert_eq!(parsed.layer_opacity.bg, Some(0.70));
        assert_eq!(parsed.layer_opacity.surface, Some(0.88));
        assert_eq!(parsed.theme_colors.bg.as_deref(), Some("#090B0E"));
        assert_eq!(parsed.theme_colors.accent.as_deref(), Some("#00FFAA"));
        assert_eq!(parsed.theme_colors.border.as_deref(), Some("#FFFFFF1A"));
    }
}

