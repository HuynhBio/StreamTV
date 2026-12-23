//! Comprehensive M3U / M3U8 / TXT playlist parser for IPTV & Viet-SimpleTV formats.
//!
//! Supports:
//! - `#EXTM3U` attributes (`url-tvg`, `x-tvg-url`, SimpleTV `$BorpasFileFormat`, etc.)
//! - `#EXTINF` attributes (`tvg-id`, `tvg-name`, `tvg-logo`, `group-title`, `tvg-chno`,
//!   `catchup`, `catchup-days`, `catchup-source`, VOD `video-title` / `video-desc`)
//! - HTTP headers & demuxer options in all 3 major formats:
//!   1. VLC: `#EXTVLCOPT:http-user-agent=...`, `#EXTVLCOPT:http-referrer=...`, `#EXTVLCOPT:http-origin=...`
//!   2. Kodi / URL pipe: `http://...m3u8|User-Agent=...&Referer=...&Origin=...&Cookie=...`
//!   3. SimpleTV / Viet-SimpleTV: `$OPT:http-referrer=...`, `$OPT:http-user-agent=...`,
//!      `$OPT:http-origin=...`, `$OPT:network-caching=...`, `$OPT:adaptive-use-avdemux`,
//!      `$OPT:avdemux-options={decryption_key=<hex>}`
//! - `#KODIPROP:` DRM detection (Widevine, PlayReady, ClearKey)
//! - AceStream 40-char hex IDs and `acestream://` URLs
//! - Multicast `udp://@ip:port` and `rtp://@ip:port` normalization
//! - Security filtering: blocks `file://` and unsupported schemes in remote playlists

use crate::player::controller::StreamHeaders;
use serde::{Deserialize, Serialize};

/// Transport / playback kind for an individual stream entry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StreamKind {
    #[default]
    Http,
    Rtmp,
    Rtsp,
    Udp,
    Rtp,
    AceStream,
}

impl StreamKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Http => "http",
            Self::Rtmp => "rtmp",
            Self::Rtsp => "rtsp",
            Self::Udp => "udp",
            Self::Rtp => "rtp",
            Self::AceStream => "acestream",
        }
    }

    pub fn from_str(s: &str) -> Self {
        match s {
            "rtmp" => Self::Rtmp,
            "rtsp" => Self::Rtsp,
            "udp" => Self::Udp,
            "rtp" => Self::Rtp,
            "acestream" => Self::AceStream,
            _ => Self::Http,
        }
    }
}

/// Detected DRM scheme from `#KODIPROP:` or stream options.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DrmScheme {
    Widevine,
    PlayReady,
    ClearKey,
    Other,
}

impl DrmScheme {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Widevine => "widevine",
            Self::PlayReady => "playready",
            Self::ClearKey => "clearkey",
            Self::Other => "drm",
        }
    }

    pub fn from_str(s: &str) -> Option<Self> {
        match s {
            "widevine" => Some(Self::Widevine),
            "playready" => Some(Self::PlayReady),
            "clearkey" => Some(Self::ClearKey),
            "drm" => Some(Self::Other),
            _ => None,
        }
    }

    /// True if `libmpv` cannot decrypt this scheme natively (Widevine / PlayReady).
    pub fn is_unsupported_hardware_drm(self) -> bool {
        matches!(self, Self::Widevine | Self::PlayReady | Self::Other)
    }
}

/// Per-stream playback options parsed from `#EXTVLCOPT`, URL pipe `|`, `$OPT:`, or `#KODIPROP`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamOptions {
    pub headers: StreamHeaders,
    /// Hex ClearKey decryption key for DASH/CENC (`$OPT:avdemux-options={decryption_key=...}`).
    pub decryption_key: Option<String>,
    /// Network caching hint in milliseconds (`$OPT:network-caching=...` or `#EXTVLCOPT:network-caching=...`).
    pub network_caching_ms: Option<u32>,
    /// Detected DRM scheme (`#KODIPROP:inputstream.adaptive.license_type=...`).
    pub drm_scheme: Option<DrmScheme>,
}

/// A single parsed channel/stream entry from an M3U/M3U8/TXT playlist.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedEntry {
    pub name: String,
    pub url: String,
    pub kind: StreamKind,
    pub group: String,
    pub logo: Option<String>,
    pub tvg_id: Option<String>,
    pub tvg_name: Option<String>,
    pub channel_number: Option<u32>,
    pub catchup: Option<String>,
    pub catchup_days: Option<u32>,
    pub catchup_source: Option<String>,
    pub video_title: Option<String>,
    pub video_desc: Option<String>,
    pub options: StreamOptions,
}

/// Complete parsed playlist including `#EXTM3U` header metadata.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ParsedPlaylist {
    pub epg_urls: Vec<String>,
    pub entries: Vec<ParsedEntry>,
    /// Count of lines skipped due to invalid or disallowed URLs (e.g. `file://` or `error`).
    pub skipped_entries: usize,
}

/// Options controlling how a playlist is parsed.
#[derive(Clone, Copy, Debug)]
pub struct ParseConfig {
    /// True when the playlist was fetched from a remote HTTP(S) URL (blocks `file://`).
    pub is_remote: bool,
    /// Allow `udp://` and `rtp://` multicast LAN/ISP streams.
    pub allow_multicast: bool,
}

impl Default for ParseConfig {
    fn default() -> Self {
        Self {
            is_remote: false,
            allow_multicast: true,
        }
    }
}

/// Parses an M3U / M3U8 / TXT playlist string into structured entries.
pub fn parse(content: &str, config: ParseConfig) -> ParsedPlaylist {
    let mut result = ParsedPlaylist::default();
    let mut pending_meta: Option<ExtInfMeta> = None;
    let mut pending_opts = StreamOptions::default();
    let mut current_group: Option<String> = None;

    for raw_line in content.lines() {
        let line = raw_line.trim_start_matches('\u{feff}').trim();
        if line.is_empty() {
            continue;
        }

        if let Some(rest) = strip_prefix_ignore_ascii_case(line, "#EXTM3U") {
            let attrs = parse_attributes(rest);
            for key in ["url-tvg", "x-tvg-url"] {
                if let Some(val) = attrs.get(key) {
                    for u in val.split([',', ';']) {
                        let u = u.trim();
                        if is_http_url(u) && !result.epg_urls.iter().any(|e| e == u) {
                            result.epg_urls.push(u.to_string());
                        }
                    }
                }
            }
            continue;
        }

        if let Some(rest) = strip_prefix_ignore_ascii_case(line, "#EXTINF:") {
            // Reset pending options when a new `#EXTINF` starts so options from an
            // orphaned `#EXTINF` (without a following stream line) cannot bleed into the next channel.
            if pending_meta.is_some() {
                pending_opts = StreamOptions::default();
            }
            pending_meta = Some(parse_extinf(rest));
            continue;
        }

        if let Some(rest) = strip_prefix_ignore_ascii_case(line, "#EXTGRP:") {
            let g = rest.trim();
            if !g.is_empty() {
                current_group = Some(g.to_string());
            }
            continue;
        }

        if let Some(rest) = strip_prefix_ignore_ascii_case(line, "#EXTVLCOPT:") {
            apply_vlc_opt(rest.trim(), &mut pending_opts);
            continue;
        }

        if let Some(rest) = strip_prefix_ignore_ascii_case(line, "#KODIPROP:") {
            apply_kodiprop(rest.trim(), &mut pending_opts);
            continue;
        }

        // Ignore all other comments & section dividers (e.g. `#---VTV---#`, `#http://...`).
        if line.starts_with('#') {
            continue;
        }

        // Non-comment line: stream URL or AceStream hash.
        let mut opts = std::mem::take(&mut pending_opts);
        let meta = pending_meta.take();

        let Some((clean_url, kind)) = parse_stream_line(line, &mut opts, config) else {
            result.skipped_entries += 1;
            continue;
        };

        let mut meta = meta.unwrap_or_else(|| ExtInfMeta {
            name: fallback_name_for_url(&clean_url),
            ..Default::default()
        });
        if meta.name.is_empty() {
            meta.name = fallback_name_for_url(&clean_url);
        }
        let group = meta
            .group
            .or_else(|| current_group.clone())
            .filter(|g| !g.is_empty())
            .unwrap_or_else(|| "Uncategorized".to_string());

        result.entries.push(ParsedEntry {
            name: meta.name,
            url: clean_url,
            kind,
            group,
            logo: meta.logo,
            tvg_id: meta.tvg_id,
            tvg_name: meta.tvg_name,
            channel_number: meta.channel_number,
            catchup: meta.catchup,
            catchup_days: meta.catchup_days,
            catchup_source: meta.catchup_source,
            video_title: meta.video_title,
            video_desc: meta.video_desc,
            options: opts,
        });
    }

    result
}

/// Returns `true` if `s` contains ASCII control characters (including `\r`, `\n`, `\0`).
pub fn contains_control_chars(s: &str) -> bool {
    s.bytes().any(|b| b < 0x20 || b == 0x7f)
}

/// Sanitizes an HTTP header value, rejecting empty values or values with CRLF / NUL / control bytes.
pub fn sanitize_header_value(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed
            .bytes()
            .any(|b| (b < 0x20 && b != b'\t') || b == 0x7f)
    {
        return None;
    }
    Some(trimmed.to_string())
}

/// Validates an extra HTTP header name per RFC 7230 and blocks security-sensitive hop/framing headers.
pub fn is_valid_header_name(name: &str) -> bool {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.len() > 64 {
        return false;
    }
    let valid_token = trimmed.bytes().all(|b| {
        b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'!' | b'#'
                    | b'$'
                    | b'%'
                    | b'&'
                    | b'\''
                    | b'*'
                    | b'+'
                    | b'-'
                    | b'.'
                    | b'^'
                    | b'_'
                    | b'`'
                    | b'|'
                    | b'~'
            )
    });
    if !valid_token {
        return false;
    }
    !matches!(
        trimmed.to_ascii_lowercase().as_str(),
        "host"
            | "transfer-encoding"
            | "content-length"
            | "connection"
            | "keep-alive"
            | "proxy-authorization"
            | "proxy-connection"
            | "te"
            | "trailer"
            | "upgrade"
    )
}

/// Validates a ClearKey / CENC hexadecimal decryption key (`1..=64` hex chars, even length).
pub fn is_valid_decryption_key(s: &str) -> bool {
    is_hex_key(s)
}

/// Validates that a multicast address is a strict `host:port` (IPv4/IPv6 socket address) with no
/// path separators, query strings, fragments, or `..` traversal sequences.
pub fn is_valid_multicast_addr(addr: &str) -> bool {
    let addr = addr.trim();
    if addr.is_empty()
        || contains_control_chars(addr)
        || addr.contains(['/', '\\', '?', '#', '@'])
        || addr.contains("..")
    {
        return false;
    }
    addr.parse::<std::net::SocketAddr>().is_ok()
}

/// Validates a stream URL against the strict protocol allowlist before handing it to
/// `libmpv`, FFmpeg, or external players.
pub fn validate_stream_url(raw: &str) -> anyhow::Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || contains_control_chars(trimmed) {
        anyhow::bail!("empty or invalid stream URL");
    }
    if trimmed.starts_with("\\\\") {
        anyhow::bail!("blocked UNC network path");
    }
    if is_acestream_hash(trimmed) {
        return Ok(trimmed.to_ascii_lowercase());
    }
    if let Some(rest) = strip_prefix_ignore_ascii_case(trimmed, "acestream://") {
        let id = rest.trim();
        if is_acestream_hash(id) {
            return Ok(format!("acestream://{}", id.to_ascii_lowercase()));
        }
        anyhow::bail!("invalid AceStream content ID");
    }

    if let Some(rest) = strip_prefix_ignore_ascii_case(trimmed, "udp://") {
        let addr = rest.trim_start_matches('@');
        if is_valid_multicast_addr(addr) {
            return Ok(trimmed.to_string());
        }
        anyhow::bail!("invalid UDP multicast address");
    }
    if let Some(rest) = strip_prefix_ignore_ascii_case(trimmed, "rtp://") {
        let addr = rest.trim_start_matches('@');
        if is_valid_multicast_addr(addr) {
            return Ok(trimmed.to_string());
        }
        anyhow::bail!("invalid RTP multicast address");
    }

    let parsed = url::Url::parse(trimmed).map_err(|_| anyhow::anyhow!("invalid stream URL"))?;
    match parsed.scheme() {
        "http" | "https" | "rtsp" | "rtsps" | "rtmp" | "rtmps" | "mms" | "mmsh"
            if parsed.has_host() =>
        {
            Ok(trimmed.to_string())
        }
        scheme => anyhow::bail!("disallowed stream scheme: {scheme}"),
    }
}

/// Normalizes a multicast URL for `libmpv` / FFmpeg:
/// - If `udpxy_base` is a valid HTTP(S) URL (e.g. `http://192.168.1.1:4022`) AND the multicast
///   address is a strict `IP:port` (blocking path traversal such as `udp://@../restart`), rewrites
///   `udp://@225.1.2.249:30120` -> `http://192.168.1.1:4022/udp/225.1.2.249:30120` and
///   `rtp://@239.12.251.207:5000` -> `http://192.168.1.1:4022/rtp/239.12.251.207:5000`.
/// - Otherwise strips the VLC-style `@` prefix (`udp://@ip:port` -> `udp://ip:port`).
pub fn resolve_multicast_url(url: &str, udpxy_base: Option<&str>) -> String {
    let udpxy = udpxy_base
        .map(str::trim)
        .filter(|b| is_http_url(b))
        .map(|b| b.trim_end_matches('/'));
    if let Some(rest) = strip_prefix_ignore_ascii_case(url, "udp://") {
        let addr = rest.trim_start_matches('@');
        if !is_valid_multicast_addr(addr) {
            return url.to_string();
        }
        if let Some(base) = udpxy {
            return format!("{base}/udp/{addr}");
        }
        return format!("udp://{addr}");
    }
    if let Some(rest) = strip_prefix_ignore_ascii_case(url, "rtp://") {
        let addr = rest.trim_start_matches('@');
        if !is_valid_multicast_addr(addr) {
            return url.to_string();
        }
        if let Some(base) = udpxy {
            return format!("{base}/rtp/{addr}");
        }
        return format!("rtp://{addr}");
    }
    url.to_string()
}

/// Normalizes a multicast URL for `libmpv` / FFmpeg without UDPxy rewriting.
#[cfg(test)]
pub fn normalize_multicast_for_mpv(url: &str) -> String {
    resolve_multicast_url(url, None)
}

/// Checks if `s` is a valid 40-character hexadecimal AceStream content ID.
pub fn is_acestream_hash(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

#[derive(Default)]
struct ExtInfMeta {
    name: String,
    group: Option<String>,
    logo: Option<String>,
    tvg_id: Option<String>,
    tvg_name: Option<String>,
    channel_number: Option<u32>,
    catchup: Option<String>,
    catchup_days: Option<u32>,
    catchup_source: Option<String>,
    video_title: Option<String>,
    video_desc: Option<String>,
}

/// Splits `#EXTINF:` into its attribute prefix and display title at the first comma
/// outside double quotes (crucial when `video-desc="..."` contains commas!).
fn split_extinf_title(rest: &str) -> (&str, &str) {
    let mut in_quotes = false;
    let bytes = rest.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b'"' => in_quotes = !in_quotes,
            b',' if !in_quotes => return (&rest[..i], rest[i + 1..].trim()),
            _ => {}
        }
    }
    (rest, "")
}

fn parse_extinf(rest: &str) -> ExtInfMeta {
    let (header, title) = split_extinf_title(rest);
    let attrs = parse_attributes(header);

    let get = |key: &str| {
        attrs
            .get(key)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    };

    let logo = get("tvg-logo").and_then(|u| is_http_url(&u).then_some(u));
    let catchup_source = get("catchup-source").filter(|src| {
        if contains_control_chars(src) || src.starts_with("\\\\") {
            return false;
        }
        // Allow relative query/path suffixes (`?utc=...`, `/archive-...`) or explicit http(s) templates.
        // Reject any other explicit scheme (`file://`, `edl://`, `lavfi://`, `avdevice://`, etc.).
        if let Some(scheme_end) = src.find(':') {
            let prefix = &src[..scheme_end];
            let looks_like_scheme = !prefix.is_empty()
                && !prefix.contains(['/', '?', '&', '$', '{'])
                && prefix.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'));
            if looks_like_scheme && !prefix.eq_ignore_ascii_case("http") && !prefix.eq_ignore_ascii_case("https") {
                return false;
            }
        }
        true
    });
    let channel_number = get("tvg-chno")
        .or_else(|| get("chno"))
        .and_then(|v| v.parse::<u32>().ok())
        .filter(|&n| n > 0);
    let catchup_days = get("catchup-days").and_then(|v| v.parse::<u32>().ok());

    ExtInfMeta {
        name: title.trim().to_string(),
        group: get("group-title"),
        logo,
        tvg_id: get("tvg-id"),
        tvg_name: get("tvg-name"),
        channel_number,
        catchup: get("catchup"),
        catchup_days,
        catchup_source,
        video_title: get("video-title"),
        video_desc: get("video-desc"),
    }
}

/// Parses `key="value"` and `key=value` pairs from an M3U directive header.
fn parse_attributes(input: &str) -> std::collections::HashMap<String, String> {
    let mut map = std::collections::HashMap::new();
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut i = 0;

    while i < len {
        // Skip whitespace and leading duration token (e.g. `-1`, `0`).
        while i < len && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= len {
            break;
        }

        let key_start = i;
        while i < len && !bytes[i].is_ascii_whitespace() && bytes[i] != b'=' {
            i += 1;
        }
        if i >= len || bytes[i] != b'=' {
            // Standalone token like `-1` without `=`: skip it.
            continue;
        }
        let key = input[key_start..i].trim().to_ascii_lowercase();
        i += 1; // consume '='

        if i >= len {
            break;
        }
        let val = if bytes[i] == b'"' {
            i += 1; // consume opening quote
            let val_start = i;
            while i < len && bytes[i] != b'"' {
                i += 1;
            }
            let v = &input[val_start..i];
            if i < len && bytes[i] == b'"' {
                i += 1;
            }
            v.to_string()
        } else {
            let val_start = i;
            while i < len && !bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            input[val_start..i].to_string()
        };

        if !key.is_empty() {
            map.insert(key, val);
        }
    }

    map
}

fn apply_vlc_opt(opt: &str, out: &mut StreamOptions) {
    let Some((k, v)) = opt.split_once('=') else {
        return;
    };
    let Some(v) = sanitize_header_value(v) else {
        return;
    };
    match k.trim().to_ascii_lowercase().as_str() {
        "http-user-agent" => out.headers.user_agent = Some(v),
        "http-referrer" | "http-referer" => out.headers.referrer = Some(v),
        "http-origin" => out.headers.origin = Some(v),
        "http-cookie" => out.headers.cookie = Some(v),
        "network-caching" => {
            if let Ok(ms) = v.parse::<u32>() {
                out.network_caching_ms = Some(ms);
            }
        }
        _ => {}
    }
}

fn apply_kodiprop(prop: &str, out: &mut StreamOptions) {
    let Some((k, v)) = prop.split_once('=') else {
        return;
    };
    let key = k.trim().to_ascii_lowercase();
    let val = v.trim();
    if key == "inputstream.adaptive.license_type" {
        let lower = val.to_ascii_lowercase();
        out.drm_scheme = Some(if lower.contains("widevine") {
            DrmScheme::Widevine
        } else if lower.contains("playready") {
            DrmScheme::PlayReady
        } else if lower.contains("clearkey") {
            DrmScheme::ClearKey
        } else {
            DrmScheme::Other
        });
    } else if key == "inputstream.adaptive.license_key" {
        // Inline ClearKey hex `kid:key` or 32-hex key; if no license_type was seen yet, mark DRM.
        if out.drm_scheme.is_none() {
            out.drm_scheme = Some(DrmScheme::Other);
        }
        if out.drm_scheme == Some(DrmScheme::ClearKey)
            && let Some((_, key_hex)) = val.split_once(':')
            && is_hex_key(key_hex.trim())
        {
            out.decryption_key = Some(key_hex.trim().to_ascii_lowercase());
        }
    } else if key == "inputstream.adaptive.stream_headers" {
        apply_pipe_params(val, out);
    }
}

/// Parses a non-comment stream line, extracting `$OPT:` (SimpleTV) and `|` (Kodi) options,
/// validating the scheme, and returning `(clean_url, StreamKind)`.
fn parse_stream_line(
    line: &str,
    opts: &mut StreamOptions,
    config: ParseConfig,
) -> Option<(String, StreamKind)> {
    // 1. Strip SimpleTV `$OPT:...` suffixes first.
    let base_before_opt = if let Some(idx) = line.find("$OPT:") {
        let opt_tail = &line[idx + "$OPT:".len()..];
        for segment in opt_tail.split("$OPT:") {
            apply_simpletv_opt(segment.trim(), opts);
        }
        line[..idx].trim()
    } else {
        line.trim()
    };

    if base_before_opt.is_empty() {
        return None;
    }

    // 2. Check bare 40-char hex AceStream ID or `acestream://` URL.
    if is_acestream_hash(base_before_opt) {
        return Some((
            base_before_opt.to_ascii_lowercase(),
            StreamKind::AceStream,
        ));
    }
    if let Some(rest) = strip_prefix_ignore_ascii_case(base_before_opt, "acestream://") {
        let id = rest.trim();
        if is_acestream_hash(id) {
            return Some((id.to_ascii_lowercase(), StreamKind::AceStream));
        }
        return None;
    }

    // 3. Strip Kodi pipe options `url|User-Agent=...&Referer=...`.
    let clean_url = if let Some((url_part, pipe_part)) = base_before_opt.split_once('|') {
        apply_pipe_params(pipe_part.trim(), opts);
        url_part.trim()
    } else {
        base_before_opt
    };

    // 4. Validate protocol and security rules.
    if contains_control_chars(clean_url) || clean_url.starts_with("\\\\") {
        return None;
    }
    let lower = clean_url.to_ascii_lowercase();
    if lower.starts_with("file://") {
        // Always reject `file://` in remote playlists (and in general for IPTV streams).
        let _ = config.is_remote;
        return None;
    }

    let kind = if lower.starts_with("http://") || lower.starts_with("https://") {
        let parsed = url::Url::parse(clean_url).ok()?;
        if !parsed.has_host() {
            return None;
        }
        StreamKind::Http
    } else if lower.starts_with("rtmp://") || lower.starts_with("rtmps://") {
        let parsed = url::Url::parse(clean_url).ok()?;
        if !parsed.has_host() {
            return None;
        }
        StreamKind::Rtmp
    } else if lower.starts_with("rtsp://") || lower.starts_with("rtsps://") {
        let parsed = url::Url::parse(clean_url).ok()?;
        if !parsed.has_host() {
            return None;
        }
        StreamKind::Rtsp
    } else if let Some(rest) = strip_prefix_ignore_ascii_case(clean_url, "udp://") {
        if !config.allow_multicast || !is_valid_multicast_addr(rest.trim_start_matches('@')) {
            return None;
        }
        StreamKind::Udp
    } else {
        let rest = strip_prefix_ignore_ascii_case(clean_url, "rtp://")?;
        if !config.allow_multicast || !is_valid_multicast_addr(rest.trim_start_matches('@')) {
            return None;
        }
        StreamKind::Rtp
    };

    Some((clean_url.to_string(), kind))
}

fn apply_simpletv_opt(seg: &str, opts: &mut StreamOptions) {
    if seg.is_empty() {
        return;
    }
    if seg.eq_ignore_ascii_case("adaptive-use-avdemux") {
        return;
    }
    let Some((k, v)) = seg.split_once('=') else {
        return;
    };
    let key = k.trim().to_ascii_lowercase();
    let Some(val) = sanitize_header_value(v) else {
        return;
    };
    match key.as_str() {
        "http-user-agent" | "user-agent" => opts.headers.user_agent = Some(val),
        "http-referrer" | "http-referer" | "referer" | "referrer" => {
            opts.headers.referrer = Some(val);
        }
        "http-origin" | "origin" => opts.headers.origin = Some(val),
        "http-cookie" | "cookie" => opts.headers.cookie = Some(val),
        "network-caching" => {
            if let Ok(ms) = val.parse::<u32>() {
                opts.network_caching_ms = Some(ms);
            }
        }
        "avdemux-options" => {
            // Format: `{decryption_key=b35e12a75a42a6f9184723a90ff42d9c}` (or comma-separated).
            let inner = val.trim_start_matches('{').trim_end_matches('}');
            for pair in inner.split(',') {
                if let Some((ok, ov)) = pair.split_once('=')
                    && ok.trim().eq_ignore_ascii_case("decryption_key")
                {
                    let hex = ov.trim();
                    if is_hex_key(hex) {
                        opts.decryption_key = Some(hex.to_ascii_lowercase());
                    }
                }
            }
        }
        _ => {}
    }
}

fn apply_pipe_params(params: &str, opts: &mut StreamOptions) {
    for part in params.split('&') {
        let Some((k, v)) = part.split_once('=') else {
            continue;
        };
        let key = k.trim();
        let Some(val) = sanitize_header_value(&urldecode(v.trim())) else {
            continue;
        };
        match key.to_ascii_lowercase().as_str() {
            "user-agent" => opts.headers.user_agent = Some(val),
            "referer" | "referrer" => opts.headers.referrer = Some(val),
            "origin" => opts.headers.origin = Some(val),
            "cookie" => opts.headers.cookie = Some(val),
            _ if is_valid_header_name(key) => opts.headers.extra.push((key.to_string(), val)),
            _ => {}
        }
    }
}

fn is_hex_key(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && s.len().is_multiple_of(2) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_http_url(s: &str) -> bool {
    let trimmed = s.trim();
    url::Url::parse(trimmed)
        .ok()
        .is_some_and(|u| matches!(u.scheme(), "http" | "https") && u.has_host())
}

fn strip_prefix_ignore_ascii_case<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    s.get(..prefix.len())
        .filter(|head| head.eq_ignore_ascii_case(prefix))
        .map(|_| &s[prefix.len()..])
}

fn fallback_name_for_url(url: &str) -> String {
    if is_acestream_hash(url) {
        return format!("AceStream {}", &url[..8]);
    }
    url::Url::parse(url)
        .ok()
        .and_then(|u| {
            u.path_segments()
                .and_then(|mut segs| segs.next_back())
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .or_else(|| u.host_str().map(str::to_string))
        })
        .unwrap_or_else(|| "Channel".to_string())
}

fn urldecode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' if i + 2 < b.len() => {
                if let Ok(hex_str) = std::str::from_utf8(&b[i + 1..i + 3])
                    && let Ok(v) = u8::from_str_radix(hex_str, 16)
                {
                    out.push(v);
                    i += 3;
                    continue;
                }
                out.push(b'%');
            }
            b'+' => out.push(b' '),
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_extm3u_epg_and_utf8_vietnamese_channels() {
        let m3u = "\u{feff}#EXTM3U url-tvg=\"https://vnepg.site/epg.xml\" $BorpasFileFormat=\"1\"\n\
#-------------------VTV-------------------#\n\
#EXTINF:-1 tvg-id=\"vtv1hd\" tvg-chno=\"1\" group-title=\"VTV\" tvg-logo=\"https://i.imgur.com/nfkmvAY.png\",VTV1 Cần Thơ\n\
https://example.com/vtv1.m3u8\n";
        let pl = parse(m3u, ParseConfig::default());
        assert_eq!(pl.epg_urls, vec!["https://vnepg.site/epg.xml"]);
        assert_eq!(pl.entries.len(), 1);
        let e = &pl.entries[0];
        assert_eq!(e.name, "VTV1 Cần Thơ");
        assert_eq!(e.group, "VTV");
        assert_eq!(e.tvg_id.as_deref(), Some("vtv1hd"));
        assert_eq!(e.channel_number, Some(1));
        assert_eq!(e.logo.as_deref(), Some("https://i.imgur.com/nfkmvAY.png"));
        assert_eq!(e.kind, StreamKind::Http);
    }

    #[test]
    fn parses_extvlcopt_kodi_pipe_and_simpletv_opt_headers_and_decryption_key() {
        let m3u = "#EXTM3U\n\
#EXTINF:-1 group-title=\"VLC\",Channel VLC\n\
#EXTVLCOPT:http-user-agent=VLC/3.0\n\
#EXTVLCOPT:http-referrer=https://ref.example/\n\
#EXTVLCOPT:http-origin=https://origin.example\n\
https://cdn.example/vlc.m3u8\n\
#EXTINF:-1 group-title=\"Kodi\",Channel Pipe\n\
https://cdn.example/kodi.m3u8|User-Agent=Kodi%20Agent&Referer=https%3A%2F%2Fkodi.ref%2F&Origin=https%3A%2F%2Fkodi.org&Cookie=sid%3D42\n\
#EXTINF:-1 group-title=\"SimpleTV\",HBO\n\
https://s2129134.cdn.mytvnet.vn/pkg20/live_dzones/hbo.smil/manifest.mpd$OPT:adaptive-use-avdemux$OPT:avdemux-options={decryption_key=3de0f38dcf014827dfd5bec38743c6a2}$OPT:http-referrer=https://st.ref/$OPT:http-user-agent=SimpleTV/1.0$OPT:network-caching=3000\n";

        let pl = parse(m3u, ParseConfig::default());
        assert_eq!(pl.entries.len(), 3);

        let vlc = &pl.entries[0];
        assert_eq!(vlc.options.headers.user_agent.as_deref(), Some("VLC/3.0"));
        assert_eq!(
            vlc.options.headers.referrer.as_deref(),
            Some("https://ref.example/")
        );
        assert_eq!(
            vlc.options.headers.origin.as_deref(),
            Some("https://origin.example")
        );

        let kodi = &pl.entries[1];
        assert_eq!(kodi.url, "https://cdn.example/kodi.m3u8");
        assert_eq!(
            kodi.options.headers.user_agent.as_deref(),
            Some("Kodi Agent")
        );
        assert_eq!(
            kodi.options.headers.referrer.as_deref(),
            Some("https://kodi.ref/")
        );
        assert_eq!(
            kodi.options.headers.origin.as_deref(),
            Some("https://kodi.org")
        );
        assert_eq!(kodi.options.headers.cookie.as_deref(), Some("sid=42"));

        let st = &pl.entries[2];
        assert_eq!(
            st.url,
            "https://s2129134.cdn.mytvnet.vn/pkg20/live_dzones/hbo.smil/manifest.mpd"
        );
        assert_eq!(
            st.options.decryption_key.as_deref(),
            Some("3de0f38dcf014827dfd5bec38743c6a2")
        );
        assert_eq!(
            st.options.headers.referrer.as_deref(),
            Some("https://st.ref/")
        );
        assert_eq!(
            st.options.headers.user_agent.as_deref(),
            Some("SimpleTV/1.0")
        );
        assert_eq!(st.options.network_caching_ms, Some(3000));
    }

    #[test]
    fn parses_vod_commas_in_quotes_relative_logos_drm_multicast_and_acestream() {
        let m3u = "#EXTM3U\n\
#EXTINF:-1 tvg-logo=\"../Channel/Logo/vtv1.png\" group-title=\"Phim\" video-title=\"Phim Âu Mỹ\" video-desc=\"Câu chuyện hay, có dấu phẩy, và nhiều tập.\",Dặm xanh - The Green Mile\n\
https://vip.opstream16.com/index.m3u8\n\
#EXTINF:-1 group-title=\"DRM\",Widevine Channel\n\
#KODIPROP:inputstream.adaptive.license_type=com.widevine.alpha\n\
https://drm.example/live.mpd\n\
#EXTINF:-1 group-title=\"FPT\",VTV1 FPT\n\
udp://@225.1.2.249:30120\n\
#EXTINF:-1 group-title=\"Viettel\",VTV1 Viettel\n\
rtp://@239.12.251.207:5000\n\
#EXTINF:-1 group-title=\"Ace Sports\",Sky Sports\n\
ec5eabe0144ccfffc337e1d6708e2afb81d0638e\n\
#EXTINF:-1 group-title=\"Blocked\",Local File\n\
file:///etc/passwd\n\
#EXTINF:-1 group-title=\"Broken\",Bad Line\n\
error\n";

        let pl = parse(
            m3u,
            ParseConfig {
                is_remote: true,
                allow_multicast: true,
            },
        );
        assert_eq!(pl.entries.len(), 5);
        assert_eq!(pl.skipped_entries, 2);

        // VOD entry with commas inside video-desc and relative logo dropped
        assert_eq!(pl.entries[0].name, "Dặm xanh - The Green Mile");
        assert_eq!(pl.entries[0].logo, None);
        assert_eq!(pl.entries[0].video_title.as_deref(), Some("Phim Âu Mỹ"));
        assert_eq!(
            pl.entries[0].video_desc.as_deref(),
            Some("Câu chuyện hay, có dấu phẩy, và nhiều tập.")
        );

        // DRM flag
        assert_eq!(pl.entries[1].options.drm_scheme, Some(DrmScheme::Widevine));

        // Multicast UDP & RTP + normalization & UDPxy rewrite
        assert_eq!(pl.entries[2].kind, StreamKind::Udp);
        assert_eq!(
            normalize_multicast_for_mpv(&pl.entries[2].url),
            "udp://225.1.2.249:30120"
        );
        assert_eq!(
            resolve_multicast_url(&pl.entries[2].url, Some("http://192.168.1.1:4022/")),
            "http://192.168.1.1:4022/udp/225.1.2.249:30120"
        );
        assert_eq!(pl.entries[3].kind, StreamKind::Rtp);
        assert_eq!(
            normalize_multicast_for_mpv(&pl.entries[3].url),
            "rtp://239.12.251.207:5000"
        );
        assert_eq!(
            resolve_multicast_url(&pl.entries[3].url, Some("http://192.168.1.1:4022")),
            "http://192.168.1.1:4022/rtp/239.12.251.207:5000"
        );

        // AceStream
        assert_eq!(pl.entries[4].kind, StreamKind::AceStream);
        assert_eq!(
            pl.entries[4].url,
            "ec5eabe0144ccfffc337e1d6708e2afb81d0638e"
        );
    }

    #[test]
    fn blocks_crlf_headers_forbidden_headers_scheme_bypass_and_udpxy_traversal() {
        let m3u = "#EXTM3U\n\
#EXTINF:-1 catchup=\"default\" catchup-source=\"file:///etc/passwd\",Bad Catchup\n\
https://cdn.example/live.m3u8|User-Agent=Ok%0d%0aX-Injected:%201&Host=evil.com&X-Safe=hello\n\
#EXTINF:-1,Orphan\n\
#EXTVLCOPT:http-cookie=secret=1\n\
#EXTINF:-1,NextClean\n\
https://cdn.example/clean.m3u8\n\
#EXTINF:-1,BadMulticast\n\
udp://@../restart\n";

        let pl = parse(m3u, ParseConfig::default());
        assert_eq!(pl.entries.len(), 2);
        assert_eq!(pl.entries[0].catchup_source, None);
        assert_eq!(pl.entries[0].options.headers.user_agent, None);
        assert_eq!(
            pl.entries[0].options.headers.extra,
            vec![("X-Safe".to_string(), "hello".to_string())]
        );
        // Orphaned #EXTINF must not leak cookie into NextClean
        assert_eq!(pl.entries[1].name, "NextClean");
        assert_eq!(pl.entries[1].options.headers.cookie, None);

        // validate_stream_url and udpxy traversal protection
        assert!(validate_stream_url("file:///etc/passwd").is_err());
        assert!(validate_stream_url("lavfi://testsrc").is_err());
        assert!(validate_stream_url("edl://foo").is_err());
        assert!(validate_stream_url("\\\\attacker\\share\\x").is_err());
        assert!(validate_stream_url("udp://@../restart").is_err());
        assert_eq!(
            resolve_multicast_url("udp://@../restart", Some("http://192.168.1.1:4022")),
            "udp://@../restart"
        );
    }
}
