//! Customizable keyboard shortcuts tailored for IPTV playback, player view, and navigation.
use gpui_kit::KeyDownEvent;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Category {
    Playback,
    View,
    Navigation,
}

impl Category {
    pub const ALL: &[Self] = &[Self::Playback, Self::View, Self::Navigation];

    pub fn title(self) -> &'static str {
        match self {
            Self::Playback => "Playback",
            Self::View => "Player view",
            Self::Navigation => "Navigation & app",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Action {
    // Playback & TV Zapping
    PlayPause,
    VolumeUp,
    VolumeDown,
    Mute,
    ChannelUp,
    ChannelDown,
    PreviousChannel,
    NextStreamSource,
    ReloadStream,
    AudioTrack,
    Subtitles,
    Screenshot,
    Record,
    // Player view
    Fullscreen,
    CompactMode,
    AlwaysOnTop,
    Pip,
    AspectRatio,
    RotateVideo,
    Stats,
    // Navigation & app
    ToggleSidebar,
    FocusSearch,
    OpenEpg,
    RefreshSources,
    OpenSettings,
    ZoomIn,
    ZoomOut,
    ResetZoom,
}

pub const ALL: &[Action] = &[
    Action::PlayPause,
    Action::VolumeUp,
    Action::VolumeDown,
    Action::Mute,
    Action::ChannelUp,
    Action::ChannelDown,
    Action::PreviousChannel,
    Action::NextStreamSource,
    Action::ReloadStream,
    Action::AudioTrack,
    Action::Subtitles,
    Action::Screenshot,
    Action::Record,
    Action::Fullscreen,
    Action::CompactMode,
    Action::AlwaysOnTop,
    Action::Pip,
    Action::AspectRatio,
    Action::RotateVideo,
    Action::Stats,
    Action::ToggleSidebar,
    Action::FocusSearch,
    Action::OpenEpg,
    Action::RefreshSources,
    Action::OpenSettings,
    Action::ZoomIn,
    Action::ZoomOut,
    Action::ResetZoom,
];

impl Action {
    pub fn id(self) -> &'static str {
        match self {
            Self::PlayPause => "play_pause",
            Self::VolumeUp => "volume_up",
            Self::VolumeDown => "volume_down",
            Self::Mute => "mute",
            Self::ChannelUp => "channel_up",
            Self::ChannelDown => "channel_down",
            Self::PreviousChannel => "previous_channel",
            Self::NextStreamSource => "next_stream_source",
            Self::ReloadStream => "reload_stream",
            Self::AudioTrack => "audio_track",
            Self::Subtitles => "subtitles",
            Self::Screenshot => "screenshot",
            Self::Record => "record",
            Self::Fullscreen => "fullscreen",
            Self::CompactMode => "compact_mode",
            Self::AlwaysOnTop => "always_on_top",
            Self::Pip => "pip",
            Self::AspectRatio => "aspect_ratio",
            Self::RotateVideo => "rotate_video",
            Self::Stats => "stats",
            Self::ToggleSidebar => "toggle_sidebar",
            Self::FocusSearch => "focus_search",
            Self::OpenEpg => "open_epg",
            Self::RefreshSources => "refresh_sources",
            Self::OpenSettings => "open_settings",
            Self::ZoomIn => "zoom_in",
            Self::ZoomOut => "zoom_out",
            Self::ResetZoom => "reset_zoom",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::PlayPause => "Play / pause",
            Self::VolumeUp => "Volume up",
            Self::VolumeDown => "Volume down",
            Self::Mute => "Mute / Unmute",
            Self::ChannelUp => "Next channel",
            Self::ChannelDown => "Previous channel",
            Self::PreviousChannel => "Back to last channel",
            Self::NextStreamSource => "Next stream source",
            Self::ReloadStream => "Reload stream",
            Self::AudioTrack => "Cycle audio track",
            Self::Subtitles => "Cycle subtitles",
            Self::Screenshot => "Screenshot",
            Self::Record => "Record stream",
            Self::Fullscreen => "Full screen",
            Self::CompactMode => "Compact / frameless mode",
            Self::AlwaysOnTop => "Always on top",
            Self::Pip => "Picture-in-picture",
            Self::AspectRatio => "Aspect ratio",
            Self::RotateVideo => "Video rotation",
            Self::Stats => "Stream statistics",
            Self::ToggleSidebar => "Toggle channel sidebar",
            Self::FocusSearch => "Focus channel search",
            Self::OpenEpg => "Open EPG guide",
            Self::RefreshSources => "Refresh playlists",
            Self::OpenSettings => "Open settings",
            Self::ZoomIn => "Zoom in",
            Self::ZoomOut => "Zoom out",
            Self::ResetZoom => "Reset zoom",
        }
    }

    pub fn default_binding(self) -> &'static str {
        match self {
            Self::PlayPause => "k",
            Self::VolumeUp => "up",
            Self::VolumeDown => "down",
            Self::Mute => "m",
            Self::ChannelUp => "pagedown",
            Self::ChannelDown => "pageup",
            Self::PreviousChannel => "backspace",
            Self::NextStreamSource => "n",
            Self::ReloadStream => "r",
            Self::AudioTrack => "a",
            Self::Subtitles => "c",
            Self::Screenshot => "shift+s",
            Self::Record => "shift+r",
            Self::Fullscreen => "f",
            Self::CompactMode => "t",
            Self::AlwaysOnTop => "p",
            Self::Pip => "i",
            Self::AspectRatio => "z",
            Self::RotateVideo => "shift+v",
            Self::Stats => "shift+i",
            Self::ToggleSidebar => "ctrl+b",
            Self::FocusSearch => "/",
            Self::OpenEpg => "e",
            Self::RefreshSources => "ctrl+r",
            Self::OpenSettings => "ctrl+,",
            Self::ZoomIn => "ctrl+=",
            Self::ZoomOut => "ctrl+-",
            Self::ResetZoom => "ctrl+0",
        }
    }

    pub fn category(self) -> Category {
        match self {
            Self::PlayPause
            | Self::VolumeUp
            | Self::VolumeDown
            | Self::Mute
            | Self::ChannelUp
            | Self::ChannelDown
            | Self::PreviousChannel
            | Self::NextStreamSource
            | Self::ReloadStream
            | Self::AudioTrack
            | Self::Subtitles
            | Self::Screenshot
            | Self::Record => Category::Playback,
            Self::Fullscreen
            | Self::CompactMode
            | Self::AlwaysOnTop
            | Self::Pip
            | Self::AspectRatio
            | Self::RotateVideo
            | Self::Stats => Category::View,
            Self::ToggleSidebar
            | Self::FocusSearch
            | Self::OpenEpg
            | Self::RefreshSources
            | Self::OpenSettings
            | Self::ZoomIn
            | Self::ZoomOut
            | Self::ResetZoom => Category::Navigation,
        }
    }
}

/// Maps Russian keyboard layout characters to their US key positions.
pub fn normalize_key_name(key: &str) -> &str {
    match key {
        "ф" | "Ф" => "a",
        "и" | "И" => "b",
        "с" | "С" => "c",
        "в" | "В" => "d",
        "у" | "У" => "e",
        "а" | "А" => "f",
        "п" | "П" => "g",
        "р" | "Р" => "h",
        "ш" | "Ш" => "i",
        "о" | "О" => "j",
        "л" | "Л" => "k",
        "д" | "Д" => "l",
        "ь" | "Ь" => "m",
        "т" | "Т" => "n",
        "щ" | "Щ" => "o",
        "з" | "З" => "p",
        "й" | "Й" => "q",
        "к" | "К" => "r",
        "ы" | "Ы" => "s",
        "е" | "Е" => "t",
        "г" | "Г" => "u",
        "м" | "М" => "v",
        "ц" | "Ц" => "w",
        "ч" | "Ч" => "x",
        "н" | "Н" => "y",
        "я" | "Я" => "z",
        "б" => ",",
        "Б" => "<",
        "ю" => ".",
        "Ю" => ">",
        "э" => "'",
        "Э" => "\"",
        _ => key,
    }
}

fn is_modifier_only(key: &str) -> bool {
    matches!(
        key,
        "" | "control"
            | "ctrl"
            | "shift"
            | "alt"
            | "option"
            | "meta"
            | "super"
            | "platform"
            | "capslock"
            | "numlock"
            | "scrolllock"
            | "fn"
    )
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct KeyBind {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub key: String,
}

impl KeyBind {
    pub fn from_parts(
        ctrl: bool,
        alt: bool,
        shift: bool,
        raw_key: &str,
        key_char: Option<&str>,
    ) -> Option<Self> {
        let lower_raw = normalize_key_name(raw_key).to_ascii_lowercase();
        if is_modifier_only(&lower_raw) {
            return None;
        }
        if !ctrl && !alt {
            let symbol = match (lower_raw.as_str(), shift, key_char) {
                (_, _, Some("<")) | (",", true, _) | ("<", _, _) => Some("<"),
                (_, _, Some(">")) | (".", true, _) | (">", _, _) => Some(">"),
                (_, _, Some("+")) | ("=", true, _) | ("+", _, _) => Some("+"),
                (_, _, Some("-")) => Some("-"),
                _ => None,
            };
            if let Some(sym) = symbol {
                return Some(Self {
                    ctrl: false,
                    alt: false,
                    shift: false,
                    key: sym.to_string(),
                });
            }
        }
        Some(Self {
            ctrl,
            alt,
            shift,
            key: lower_raw,
        })
    }

    pub fn from_event(ev: &KeyDownEvent) -> Option<Self> {
        let m = &ev.keystroke.modifiers;
        if m.platform {
            return None;
        }
        Self::from_parts(
            m.control,
            m.alt,
            m.shift,
            &ev.keystroke.key,
            ev.keystroke.key_char.as_deref(),
        )
    }

    pub fn parse(raw: &str) -> Option<Self> {
        let s = raw.trim();
        if s.is_empty() {
            return None;
        }
        let (mut ctrl, mut alt, mut shift) = (false, false, false);
        let mut rest = s;
        loop {
            let lower = rest.to_ascii_lowercase();
            if lower.starts_with("ctrl+") && rest.len() > 5 {
                ctrl = true;
                rest = &rest[5..];
            } else if lower.starts_with("control+") && rest.len() > 8 {
                ctrl = true;
                rest = &rest[8..];
            } else if lower.starts_with("alt+") && rest.len() > 4 {
                alt = true;
                rest = &rest[4..];
            } else if lower.starts_with("shift+") && rest.len() > 6 {
                shift = true;
                rest = &rest[6..];
            } else {
                break;
            }
        }
        let key = normalize_key_name(rest).to_ascii_lowercase();
        if is_modifier_only(&key) {
            return None;
        }
        Some(Self {
            ctrl,
            alt,
            shift,
            key,
        })
    }

    pub fn to_canonical(&self) -> String {
        let mut out = String::new();
        if self.ctrl {
            out.push_str("ctrl+");
        }
        if self.alt {
            out.push_str("alt+");
        }
        if self.shift {
            out.push_str("shift+");
        }
        out.push_str(&self.key);
        out
    }

    pub fn display(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if self.ctrl {
            parts.push("Ctrl".into());
        }
        if self.alt {
            parts.push("Alt".into());
        }
        if self.shift {
            parts.push("Shift".into());
        }
        let label = match self.key.as_str() {
            "space" => "Space".into(),
            "left" => "←".into(),
            "right" => "→".into(),
            "up" => "↑".into(),
            "down" => "↓".into(),
            "enter" | "return" => "Enter".into(),
            "escape" => "Esc".into(),
            "backspace" => "Backspace".into(),
            "delete" => "Delete".into(),
            "tab" => "Tab".into(),
            "home" => "Home".into(),
            "end" => "End".into(),
            "pageup" => "PgUp".into(),
            "pagedown" => "PgDn".into(),
            k if k.len() == 1 && k.as_bytes()[0].is_ascii_alphabetic() => k.to_ascii_uppercase(),
            k if k.starts_with('f')
                && k.len() <= 3
                && k[1..].chars().all(|c| c.is_ascii_digit()) =>
            {
                k.to_ascii_uppercase()
            }
            k => k.to_string(),
        };
        parts.push(label);
        parts.join("+")
    }
}

pub fn binding_for(overrides: &HashMap<String, String>, action: Action) -> String {
    match overrides.get(action.id()) {
        Some(v) => v.clone(),
        None => action.default_binding().to_string(),
    }
}

pub fn is_custom(overrides: &HashMap<String, String>, action: Action) -> bool {
    overrides
        .get(action.id())
        .is_some_and(|v| v != action.default_binding())
}

pub fn display_for(overrides: &HashMap<String, String>, action: Action) -> String {
    KeyBind::parse(&binding_for(overrides, action))
        .map(|b| b.display())
        .unwrap_or_default()
}

pub fn matches_bind(overrides: &HashMap<String, String>, action: Action, pressed: &KeyBind) -> bool {
    let raw = binding_for(overrides, action);
    let Some(expected) = KeyBind::parse(&raw) else {
        return false;
    };
    if expected == *pressed {
        return true;
    }
    if !is_custom(overrides, action) {
        match action {
            Action::RefreshSources
                if !pressed.ctrl && !pressed.alt && !pressed.shift && pressed.key == "f5" =>
            {
                return true;
            }
            Action::ToggleSidebar
                if !pressed.ctrl && !pressed.alt && !pressed.shift && pressed.key == "tab" =>
            {
                return true;
            }
            Action::ZoomIn
                if pressed.ctrl && !pressed.alt && matches!(pressed.key.as_str(), "+" | "=") =>
            {
                return true;
            }
            Action::ZoomOut if pressed.ctrl && !pressed.alt && pressed.key == "-" => {
                return true;
            }
            _ => {}
        }
    }
    false
}

pub fn match_in(
    overrides: &HashMap<String, String>,
    actions: &[Action],
    ev: &KeyDownEvent,
) -> Option<Action> {
    let pressed = KeyBind::from_event(ev)?;
    actions
        .iter()
        .copied()
        .find(|&a| matches_bind(overrides, a, &pressed))
}

pub fn set_binding(
    overrides: &mut HashMap<String, String>,
    action: Action,
    canonical: &str,
) -> Option<Action> {
    let parsed = KeyBind::parse(canonical);
    let normalized = parsed.as_ref().map(KeyBind::to_canonical).unwrap_or_default();
    let mut cleared = None;
    if let Some(ref bind) = parsed {
        for &other in ALL {
            if other != action
                && (binding_for(overrides, other) == normalized
                    || matches_bind(overrides, other, bind))
            {
                clear_binding(overrides, other);
                cleared = Some(other);
            }
        }
    }
    if normalized == action.default_binding() {
        overrides.remove(action.id());
    } else {
        overrides.insert(action.id().to_string(), normalized);
    }
    cleared
}

pub fn clear_binding(overrides: &mut HashMap<String, String>, action: Action) {
    if action.default_binding().is_empty() {
        overrides.remove(action.id());
    } else {
        overrides.insert(action.id().to_string(), String::new());
    }
}

pub fn reset_binding(overrides: &mut HashMap<String, String>, action: Action) -> Option<Action> {
    set_binding(overrides, action, action.default_binding())
}

pub fn reset_all(overrides: &mut HashMap<String, String>) {
    overrides.clear();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_default_bindings_are_unique_and_valid() {
        let mut ids = std::collections::HashSet::new();
        let mut defaults = std::collections::HashSet::new();
        for &action in ALL {
            assert!(ids.insert(action.id()), "duplicate action id: {}", action.id());
            let def = action.default_binding();
            if !def.is_empty() {
                let parsed = KeyBind::parse(def)
                    .unwrap_or_else(|| panic!("invalid default binding {def} for {}", action.id()));
                assert_eq!(
                    parsed.to_canonical(),
                    def,
                    "non-canonical default binding for {}",
                    action.id()
                );
                assert!(
                    defaults.insert(def),
                    "duplicate default binding {def} on {}",
                    action.id()
                );
            }
        }
    }

    #[test]
    fn resolves_conflicts_clears_and_resets() {
        let mut map = HashMap::new();
        let conflict = set_binding(&mut map, Action::Fullscreen, "k");
        assert_eq!(conflict, Some(Action::PlayPause));
        assert_eq!(binding_for(&map, Action::Fullscreen), "k");
        assert_eq!(binding_for(&map, Action::PlayPause), "");
        assert!(is_custom(&map, Action::Fullscreen));

        let conflict2 = reset_binding(&mut map, Action::PlayPause);
        assert_eq!(conflict2, Some(Action::Fullscreen));
        assert_eq!(binding_for(&map, Action::PlayPause), "k");

        reset_all(&mut map);
        assert!(map.is_empty());
        assert_eq!(binding_for(&map, Action::Fullscreen), "f");
    }

    #[test]
    fn default_iptv_aliases_work() {
        let map = HashMap::new();
        assert!(matches_bind(&map, Action::RefreshSources, &KeyBind::parse("f5").unwrap()));
        assert!(matches_bind(&map, Action::ToggleSidebar, &KeyBind::parse("tab").unwrap()));
        assert!(matches_bind(&map, Action::ZoomIn, &KeyBind::parse("ctrl++").unwrap()));
        assert!(matches_bind(&map, Action::ZoomOut, &KeyBind::parse("ctrl+shift+-").unwrap()));
    }

    #[test]
    fn resolves_conflicts_with_default_aliases_like_tab_and_f5() {
        let mut map = HashMap::new();
        let cleared = set_binding(&mut map, Action::Fullscreen, "tab");
        assert_eq!(cleared, Some(Action::ToggleSidebar));
        assert_eq!(binding_for(&map, Action::ToggleSidebar), "");

        let cleared2 = set_binding(&mut map, Action::Mute, "f5");
        assert_eq!(cleared2, Some(Action::RefreshSources));
        assert_eq!(binding_for(&map, Action::RefreshSources), "");
    }
}

