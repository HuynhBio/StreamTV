//! XMLTV (`.xml` and `.xml.gz`) Electronic Program Guide parser, SQLite indexer, and Now/Next lookup.
use crate::iptv::merge::fold_vietnamese;
use crate::store::db;
use anyhow::{Context, Result, bail};
use chrono::{NaiveDate, TimeZone, Utc};
use flate2::read::GzDecoder;
use quick_xml::Reader;
use quick_xml::events::Event;
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::Path;

/// Maximum compressed or uncompressed EPG download size (64 MiB).
pub const MAX_EPG_BYTES: u64 = 64 * 1024 * 1024;
/// Retention window for past programmes before automatic pruning (24 hours).
const PAST_RETENTION_SECS: i64 = 24 * 3600;

/// Built-in public community XMLTV EPG source preset.
#[derive(Clone, Copy, Debug)]
pub struct EpgPreset {
    pub name: &'static str,
    pub url: &'static str,
    pub default_seeded: bool,
}

/// Curated public XMLTV EPG presets (Vietnam + International) available for 1-click import.
pub const BUILTIN_EPG_PRESETS: &[EpgPreset] = &[
    EpgPreset {
        name: "Lịch Phát Sóng VN",
        url: "https://lichphatsong.io.vn/epg.xml",
        default_seeded: true,
    },
    EpgPreset {
        name: "VNEPG",
        url: "https://vnepg.site/epg.xml",
        default_seeded: true,
    },
    EpgPreset {
        name: "EPG.io.vn",
        url: "https://epg.io.vn/epg.xml",
        default_seeded: true,
    },
    EpgPreset {
        name: "Open-EPG (VN)",
        url: "https://www.open-epg.com/files/vietnam.xml.gz",
        default_seeded: false,
    },
    EpgPreset {
        name: "Free-EPG (VN)",
        url: "https://free-epg.de/api/epg/vn.xml.gz",
        default_seeded: false,
    },
    EpgPreset {
        name: "EPGShare01 (VN)",
        url: "https://epgshare01.online/epgshare01/epg_ripper_VN1.xml.gz",
        default_seeded: false,
    },
    EpgPreset {
        name: "EPG.pw (VN)",
        url: "https://epg.pw/xmltv/epg_VN.xml.gz",
        default_seeded: false,
    },
    EpgPreset {
        name: "EPGShare01 (Global)",
        url: "https://epgshare01.online/epgshare01/epg_ripper_ALL_SOURCES1.xml.gz",
        default_seeded: false,
    },
];

/// Curated EPG directory/index web pages that list downloadable `.xml` / `.xml.gz` guides.
#[derive(Clone, Copy, Debug)]
pub struct EpgDirectory {
    pub name: &'static str,
    pub url: &'static str,
}

pub const BUILTIN_EPG_DIRECTORIES: &[EpgDirectory] = &[
    EpgDirectory {
        name: "Open-EPG",
        url: "https://www.open-epg.com/app/guides.php",
    },
    EpgDirectory {
        name: "IPTV-EPG.org",
        url: "https://iptv-epg.org/guides",
    },
    EpgDirectory {
        name: "EPG.lat",
        url: "https://epg.lat/files/",
    },
    EpgDirectory {
        name: "EPGShare01",
        url: "https://epgshare01.online/epgshare01/",
    },
];

/// An XMLTV `.xml` or `.xml.gz` guide discovered from an online EPG directory page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscoveredEpg {
    pub name: String,
    pub url: String,
    pub is_gzip: bool,
}

fn is_xmltv_url_path(candidate: &str) -> Option<bool> {
    let before_q = candidate.split(&['?', '#'][..]).next().unwrap_or(candidate);
    let lower = before_q.to_ascii_lowercase();
    if lower.ends_with(".xml.gz") {
        Some(true)
    } else if lower.ends_with(".xml") {
        Some(false)
    } else {
        None
    }
}

fn friendly_epg_name(u: &url::Url) -> String {
    let fname = u
        .path_segments()
        .and_then(|mut segs| segs.next_back())
        .unwrap_or("epg");
    let stem = fname
        .strip_suffix(".xml.gz")
        .or_else(|| fname.strip_suffix(".XML.GZ"))
        .or_else(|| fname.strip_suffix(".xml"))
        .or_else(|| fname.strip_suffix(".XML"))
        .unwrap_or(fname);
    let clean = stem.replace(['_', '-'], " ").trim().to_string();
    if clean.is_empty() {
        u.host_str().unwrap_or("XMLTV EPG").to_string()
    } else {
        clean
    }
}

/// Extracts all unique `.xml` and `.xml.gz` EPG URLs from an HTML directory/index page,
/// supporting `<a href=...>`, `<input value=...>`, `data-url=...`, and bare `http(s)://` URLs.
pub fn extract_xmltv_links(html: &str, base_url: &str) -> Vec<DiscoveredEpg> {
    let Ok(base) = url::Url::parse(base_url.trim()) else {
        return Vec::new();
    };
    let mut seen: HashSet<String> = HashSet::new();
    let mut out: Vec<DiscoveredEpg> = Vec::new();

    let mut consider = |raw: &str| {
        let trimmed = raw.trim().trim_matches(&['"', '\'', '(', ')', ',', ';'][..]);
        if trimmed.is_empty()
            || trimmed.starts_with("javascript:")
            || trimmed.starts_with("mailto:")
            || trimmed.starts_with('#')
        {
            return;
        }
        let unescaped = unescape_xml(trimmed);
        let Some(is_gzip) = is_xmltv_url_path(&unescaped) else {
            return;
        };
        let Ok(resolved) = base.join(&unescaped) else {
            return;
        };
        if !matches!(resolved.scheme(), "http" | "https") || !resolved.has_host() {
            return;
        }
        let url_str = resolved.to_string();
        if seen.insert(url_str.to_ascii_lowercase()) {
            out.push(DiscoveredEpg {
                name: friendly_epg_name(&resolved),
                url: url_str,
                is_gzip,
            });
        }
    };

    // 1. Scan common HTML attribute values (`href=`, `value=`, `data-url=`, `data-clipboard-text=`)
    let lower_html = html.to_ascii_lowercase();
    for attr in ["href=", "value=", "data-url=", "data-clipboard-text="] {
        let mut pos = 0usize;
        while let Some(rel) = lower_html[pos..].find(attr) {
            let val_start = pos + rel + attr.len();
            let rest = &html[val_start..];
            let trimmed_start = rest.trim_start();
            let advance = rest.len() - trimmed_start.len();
            if let Some(quote) = trimmed_start.chars().next().filter(|&c| c == '"' || c == '\'') {
                let inner = &trimmed_start[1..];
                if let Some(end) = inner.find(quote) {
                    consider(&inner[..end]);
                    pos = val_start + advance + 1 + end + 1;
                    continue;
                }
            } else {
                let end = trimmed_start
                    .find(|c: char| c.is_whitespace() || c == '>' || c == '<')
                    .unwrap_or(trimmed_start.len());
                consider(&trimmed_start[..end]);
                pos = val_start + advance + end;
                continue;
            }
            pos = val_start;
        }
    }

    // 2. Scan bare http:// and https:// URLs in text/JSON/tables
    for scheme in ["https://", "http://"] {
        let mut pos = 0usize;
        while let Some(rel) = html[pos..].find(scheme) {
            let start = pos + rel;
            let tail = &html[start..];
            let end = tail
                .find(|c: char| {
                    c.is_whitespace()
                        || matches!(c, '"' | '\'' | '<' | '>' | '`' | '\\' | '[' | ']' | '{' | '}')
                })
                .unwrap_or(tail.len());
            consider(&tail[..end]);
            pos = start + end.max(scheme.len());
        }
    }

    out.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
    out
}

/// Downloads an EPG directory/index page (e.g. Open-EPG, IPTV-EPG.org, EPG.lat) and returns
/// all discovered `.xml` and `.xml.gz` links. Blocking — call on a background thread.
pub fn discover_epg_links(directory_url: &str) -> Result<Vec<DiscoveredEpg>> {
    let trimmed = directory_url.trim();
    let u = url::Url::parse(trimmed).context("invalid EPG directory URL")?;
    if !matches!(u.scheme(), "http" | "https") || !u.has_host() {
        bail!("only http:// and https:// directory URLs are supported");
    }
    let bytes = crate::http::get_bytes_limited(trimmed, &[], 16 * 1024 * 1024)
        .with_context(|| format!("failed to fetch EPG directory {trimmed}"))?;
    let html = String::from_utf8_lossy(&bytes);
    let links = extract_xmltv_links(&html, trimmed);
    if links.is_empty() {
        bail!("no .xml or .xml.gz EPG links found on this page");
    }
    Ok(links)
}

/// Registers the lightweight default EPG presets once on first launch (only when no EPG sources
/// exist yet and the user hasn't already initialized/cleared them).
pub fn seed_default_epg_sources() -> usize {
    if crate::store::kv_get("epg_defaults_seeded").as_deref() == Some("1") {
        return 0;
    }
    let existing = list_epg_sources();
    if !existing.is_empty() {
        crate::store::kv_set("epg_defaults_seeded", "1");
        return 0;
    }
    let mut added = 0usize;
    for preset in BUILTIN_EPG_PRESETS.iter().filter(|p| p.default_seeded) {
        if upsert_epg_source(preset.name, preset.url, false, 0).is_ok() {
            added += 1;
        }
    }
    crate::store::kv_set("epg_defaults_seeded", "1");
    added
}

/// SQLite DDL for EPG sources, channel aliases, and indexed programmes.
pub const EPG_TABLES: &str = "\
CREATE TABLE IF NOT EXISTS epg_sources (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL,
    location TEXT NOT NULL UNIQUE,
    is_local INTEGER NOT NULL DEFAULT 0,
    enabled INTEGER NOT NULL DEFAULT 1,
    offset_hours INTEGER NOT NULL DEFAULT 0,
    stored_path TEXT,
    updated_at INTEGER NOT NULL DEFAULT 0,
    programme_count INTEGER NOT NULL DEFAULT 0,
    last_error TEXT
);
CREATE TABLE IF NOT EXISTS epg_channels (
    source_id INTEGER NOT NULL REFERENCES epg_sources(id) ON DELETE CASCADE,
    xml_id TEXT NOT NULL,
    norm_id TEXT NOT NULL,
    display_name TEXT NOT NULL,
    norm_name TEXT NOT NULL,
    PRIMARY KEY (source_id, xml_id)
);
CREATE INDEX IF NOT EXISTS idx_epg_channels_norm_id ON epg_channels(norm_id);
CREATE INDEX IF NOT EXISTS idx_epg_channels_norm_name ON epg_channels(norm_name);
CREATE TABLE IF NOT EXISTS epg_programmes (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    source_id INTEGER NOT NULL REFERENCES epg_sources(id) ON DELETE CASCADE,
    xml_channel_id TEXT NOT NULL,
    norm_channel_id TEXT NOT NULL,
    start_ts INTEGER NOT NULL,
    stop_ts INTEGER NOT NULL,
    title TEXT NOT NULL,
    search_title TEXT NOT NULL,
    description TEXT,
    category TEXT
);
CREATE INDEX IF NOT EXISTS idx_epg_prog_lookup ON epg_programmes(norm_channel_id, start_ts, stop_ts);
CREATE INDEX IF NOT EXISTS idx_epg_prog_stop ON epg_programmes(stop_ts);
CREATE INDEX IF NOT EXISTS idx_epg_prog_search ON epg_programmes(search_title);";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EpgSourceRecord {
    pub id: i64,
    pub name: String,
    pub location: String,
    pub is_local: bool,
    pub enabled: bool,
    pub offset_hours: i32,
    pub stored_path: Option<String>,
    pub updated_at: i64,
    pub programme_count: usize,
    pub last_error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EpgChannelEntry {
    pub xml_id: String,
    pub display_name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EpgProgramme {
    pub channel_id: String,
    pub start_ts: i64,
    pub stop_ts: i64,
    pub title: String,
    pub description: Option<String>,
    pub category: Option<String>,
}

impl EpgProgramme {
    /// Progress fraction in `[0.0, 1.0]` at `now_ts`.
    pub fn progress_at(&self, now_ts: i64) -> f32 {
        let dur = (self.stop_ts - self.start_ts).max(1);
        ((now_ts - self.start_ts) as f32 / dur as f32).clamp(0.0, 1.0)
    }

    pub fn is_live_at(&self, now_ts: i64) -> bool {
        now_ts >= self.start_ts && now_ts < self.stop_ts
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NowNext {
    pub now: Option<EpgProgramme>,
    pub next: Option<EpgProgramme>,
}

#[derive(Clone, Debug, Default)]
pub struct ParsedXmltv {
    pub channels: Vec<EpgChannelEntry>,
    pub programmes: Vec<EpgProgramme>,
}

#[derive(Clone, Debug)]
pub struct EpgLoadSummary {
    pub source_name: String,
    pub channel_count: usize,
    pub programme_count: usize,
}

/// Parses an XMLTV timestamp such as `20261223200000 +0700`, `20261223130000 Z`, or `20261223130000`
/// into a UTC Unix timestamp in seconds.
pub fn parse_xmltv_time(raw: &str) -> Option<i64> {
    let trimmed = raw.trim();
    if trimmed.len() < 12 {
        return None;
    }
    let digits_part = trimmed.split_whitespace().next()?;
    let b = digits_part.as_bytes();
    if b.len() < 12 || !b[..12].iter().all(u8::is_ascii_digit) {
        return None;
    }
    let year: i32 = digits_part.get(0..4)?.parse().ok()?;
    let month: u32 = digits_part.get(4..6)?.parse().ok()?;
    let day: u32 = digits_part.get(6..8)?.parse().ok()?;
    let hour: u32 = digits_part.get(8..10)?.parse().ok()?;
    let min: u32 = digits_part.get(10..12)?.parse().ok()?;
    let sec: u32 = if digits_part.len() >= 14 && b[12..14].iter().all(u8::is_ascii_digit) {
        digits_part.get(12..14)?.parse().ok()?
    } else {
        0
    };

    let naive = NaiveDate::from_ymd_opt(year, month, day)?.and_hms_opt(hour, min, sec)?;
    let base_utc = Utc.from_utc_datetime(&naive).timestamp();

    let tz_part = trimmed[digits_part.len()..].trim();
    let offset_secs: i64 = if tz_part.is_empty() || tz_part.eq_ignore_ascii_case("Z") || tz_part.eq_ignore_ascii_case("UTC") {
        0
    } else if tz_part.len() >= 5 && (tz_part.starts_with('+') || tz_part.starts_with('-')) {
        let sign = if tz_part.starts_with('-') { -1i64 } else { 1i64 };
        let oh: i64 = tz_part.get(1..3)?.parse().ok()?;
        let om: i64 = tz_part.get(3..5)?.parse().ok()?;
        sign * (oh * 3600 + om * 60)
    } else {
        0
    };

    Some(base_utc - offset_secs)
}

/// Decompresses gzip bytes when the gzip magic header (`1f 8b`) is present; otherwise returns raw bytes.
pub fn maybe_gunzip(bytes: &[u8]) -> Result<Vec<u8>> {
    if bytes.len() >= 2 && bytes[0] == 0x1f && bytes[1] == 0x8b {
        let mut decoder = GzDecoder::new(bytes);
        let mut out = Vec::new();
        decoder
            .by_ref()
            .take(128 * 1024 * 1024)
            .read_to_end(&mut out)
            .context("failed to decompress gzip XMLTV payload")?;
        Ok(out)
    } else {
        Ok(bytes.to_vec())
    }
}

/// Parses XMLTV XML bytes (`.xml` or `.xml.gz`), skipping programmes that ended before `min_stop_ts`.
pub fn parse_xmltv_bytes(bytes: &[u8], min_stop_ts: i64) -> Result<ParsedXmltv> {
    let raw = maybe_gunzip(bytes)?;
    let xml = String::from_utf8_lossy(&raw);
    Ok(parse_xmltv_str(&xml, min_stop_ts))
}

/// Streaming XMLTV parser using `quick-xml`.
pub fn parse_xmltv_str(xml: &str, min_stop_ts: i64) -> ParsedXmltv {
    let mut reader = Reader::from_str(xml);

    let mut parsed = ParsedXmltv::default();
    let mut cur_channel_id: Option<String> = None;
    let mut cur_channel_name: Option<String> = None;
    let mut cur_prog: Option<EpgProgramme> = None;
    let mut text_field: Option<TextField> = None;
    let mut text_buf = String::new();

    #[derive(Clone, Copy)]
    enum TextField {
        DisplayName,
        Title,
        Desc,
        Category,
    }

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => match e.name().as_ref() {
                b"channel" => {
                    cur_channel_id = attr_str(e, b"id");
                    cur_channel_name = None;
                }
                b"display-name" if cur_channel_id.is_some() => {
                    text_field = Some(TextField::DisplayName);
                    text_buf.clear();
                }
                b"programme" => {
                    let ch = attr_str(e, b"channel").unwrap_or_default();
                    let start = attr_str(e, b"start")
                        .and_then(|s| parse_xmltv_time(&s))
                        .unwrap_or(0);
                    let stop = attr_str(e, b"stop")
                        .and_then(|s| parse_xmltv_time(&s))
                        .unwrap_or(start + 1800);
                    if !ch.is_empty() && start > 0 && stop >= min_stop_ts {
                        cur_prog = Some(EpgProgramme {
                            channel_id: ch,
                            start_ts: start,
                            stop_ts: stop.max(start),
                            title: String::new(),
                            description: None,
                            category: None,
                        });
                    } else {
                        cur_prog = None;
                    }
                }
                b"title" if cur_prog.is_some() => {
                    text_field = Some(TextField::Title);
                    text_buf.clear();
                }
                b"desc" if cur_prog.is_some() => {
                    text_field = Some(TextField::Desc);
                    text_buf.clear();
                }
                b"category" if cur_prog.is_some() => {
                    text_field = Some(TextField::Category);
                    text_buf.clear();
                }
                _ => {}
            },
            Ok(Event::Text(ref e)) if text_field.is_some() => {
                let raw_txt = String::from_utf8_lossy(e.as_ref());
                text_buf.push_str(&unescape_xml(&raw_txt));
            }
            Ok(Event::CData(ref e)) if text_field.is_some() => {
                text_buf.push_str(&String::from_utf8_lossy(e.as_ref()));
            }
            Ok(Event::GeneralRef(ref e)) if text_field.is_some() => {
                let ent = String::from_utf8_lossy(e.as_ref());
                push_xml_entity(&mut text_buf, &ent);
            }
            Ok(Event::End(ref e)) => match e.name().as_ref() {
                b"channel" => {
                    if let Some(id) = cur_channel_id.take() {
                        let name = cur_channel_name.take().unwrap_or_else(|| id.clone());
                        parsed.channels.push(EpgChannelEntry {
                            xml_id: id,
                            display_name: name,
                        });
                    }
                    text_field = None;
                    text_buf.clear();
                }
                b"programme" => {
                    if let Some(prog) = cur_prog.take()
                        && !prog.title.is_empty()
                    {
                        parsed.programmes.push(prog);
                    }
                    text_field = None;
                    text_buf.clear();
                }
                b"display-name" | b"title" | b"desc" | b"category" => {
                    if let Some(field) = text_field.take() {
                        let text = text_buf.trim().to_string();
                        if !text.is_empty() {
                            match field {
                                TextField::DisplayName => {
                                    if cur_channel_name.is_none() {
                                        cur_channel_name = Some(text);
                                    }
                                }
                                TextField::Title => {
                                    if let Some(p) = &mut cur_prog
                                        && p.title.is_empty()
                                    {
                                        p.title = text;
                                    }
                                }
                                TextField::Desc => {
                                    if let Some(p) = &mut cur_prog
                                        && p.description.is_none()
                                    {
                                        p.description = Some(text);
                                    }
                                }
                                TextField::Category => {
                                    if let Some(p) = &mut cur_prog
                                        && p.category.is_none()
                                    {
                                        p.category = Some(text);
                                    }
                                }
                            }
                        }
                    }
                    text_buf.clear();
                }
                _ => {}
            },
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }

    parsed
}

fn push_xml_entity(out: &mut String, ent: &str) {
    match ent {
        "amp" => out.push('&'),
        "lt" => out.push('<'),
        "gt" => out.push('>'),
        "quot" => out.push('"'),
        "apos" => out.push('\''),
        "nbsp" => out.push(' '),
        n if n.starts_with('#') => {
            let parsed = if let Some(hex) = n.strip_prefix("#x").or_else(|| n.strip_prefix("#X")) {
                u32::from_str_radix(hex, 16).ok()
            } else {
                n[1..].parse::<u32>().ok()
            };
            if let Some(ch) = parsed.and_then(char::from_u32) {
                out.push(ch);
            }
        }
        other => {
            out.push('&');
            out.push_str(other);
            out.push(';');
        }
    }
}

fn attr_str(e: &quick_xml::events::BytesStart<'_>, key: &[u8]) -> Option<String> {
    for attr in e.attributes().flatten() {
        if attr.key.as_ref() == key {
            let raw = String::from_utf8_lossy(&attr.value);
            return Some(unescape_xml(&raw));
        }
    }
    None
}

fn unescape_xml(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some((head, tail)) = rest.split_once('&') {
        out.push_str(head);
        if let Some((ent, after)) = tail.split_once(';') {
            match ent {
                "amp" => out.push('&'),
                "lt" => out.push('<'),
                "gt" => out.push('>'),
                "quot" => out.push('"'),
                "apos" => out.push('\''),
                "nbsp" => out.push(' '),
                n if n.starts_with('#') => {
                    let parsed = if let Some(hex) = n.strip_prefix("#x").or_else(|| n.strip_prefix("#X")) {
                        u32::from_str_radix(hex, 16).ok()
                    } else {
                        n[1..].parse::<u32>().ok()
                    };
                    if let Some(ch) = parsed.and_then(char::from_u32) {
                        out.push(ch);
                    }
                }
                other => {
                    out.push('&');
                    out.push_str(other);
                    out.push(';');
                }
            }
            rest = after;
        } else {
            out.push('&');
            rest = tail;
        }
    }
    out.push_str(rest);
    out
}

pub fn norm_epg_key(raw: &str) -> String {
    raw.trim().to_ascii_lowercase()
}

// ───────────────────────── SQLite storage & loader ─────────────────────────

fn now_unix() -> i64 {
    Utc::now().timestamp()
}

pub fn upsert_epg_source(
    name: &str,
    location: &str,
    is_local: bool,
    offset_hours: i32,
) -> Result<i64> {
    let conn = db().lock();
    upsert_epg_source_in(&conn, name, location, is_local, offset_hours)
}

pub(crate) fn upsert_epg_source_in(
    conn: &Connection,
    name: &str,
    location: &str,
    is_local: bool,
    offset_hours: i32,
) -> Result<i64> {
    conn.execute(
        "INSERT INTO epg_sources (name, location, is_local, enabled, offset_hours)
         VALUES (?1, ?2, ?3, 1, ?4)
         ON CONFLICT(location) DO UPDATE SET
            name = excluded.name,
            is_local = excluded.is_local,
            offset_hours = excluded.offset_hours",
        params![name, location, is_local as i32, offset_hours.clamp(-12, 12)],
    )?;
    let id: i64 = conn.query_row(
        "SELECT id FROM epg_sources WHERE location = ?1",
        [location],
        |r| r.get(0),
    )?;
    Ok(id)
}

pub fn list_epg_sources() -> Vec<EpgSourceRecord> {
    let conn = db().lock();
    list_epg_sources_in(&conn)
}

pub(crate) fn list_epg_sources_in(conn: &Connection) -> Vec<EpgSourceRecord> {
    let Ok(mut st) = conn.prepare(
        "SELECT id, name, location, is_local, enabled, offset_hours, stored_path, updated_at, programme_count, last_error
         FROM epg_sources ORDER BY id ASC",
    ) else {
        return Vec::new();
    };
    st.query_map([], |r| {
        Ok(EpgSourceRecord {
            id: r.get(0)?,
            name: r.get(1)?,
            location: r.get(2)?,
            is_local: r.get::<_, i32>(3)? != 0,
            enabled: r.get::<_, i32>(4)? != 0,
            offset_hours: r.get(5)?,
            stored_path: r.get(6)?,
            updated_at: r.get(7)?,
            programme_count: r.get::<_, i64>(8)?.max(0) as usize,
            last_error: r.get(9)?,
        })
    })
    .map(|rows| rows.filter_map(Result::ok).collect())
    .unwrap_or_default()
}

/// Auto-discovers `url-tvg` / `x-tvg-url` links saved on M3U playlist sources and registers any new ones.
pub fn sync_epg_urls_from_playlists() -> usize {
    let conn = db().lock();
    let urls: Vec<(String, String)> = {
        let Ok(mut st) = conn.prepare(
            "SELECT name, epg_url FROM sources WHERE enabled = 1 AND epg_url IS NOT NULL AND TRIM(epg_url) != ''",
        ) else {
            return 0;
        };
        st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .map(|rows| rows.filter_map(Result::ok).collect())
            .unwrap_or_default()
    };
    let mut added = 0usize;
    for (src_name, epg_url) in urls {
        let exists: bool = conn
            .query_row(
                "SELECT 1 FROM epg_sources WHERE location = ?1",
                [&epg_url],
                |_| Ok(true),
            )
            .optional()
            .ok()
            .flatten()
            .unwrap_or(false);
        if !exists && upsert_epg_source_in(&conn, &format!("{src_name} EPG"), &epg_url, false, 0).is_ok() {
            added += 1;
        }
    }
    added
}

pub fn set_epg_source_offset(id: i64, offset_hours: i32) -> Result<()> {
    let conn = db().lock();
    conn.execute(
        "UPDATE epg_sources SET offset_hours = ?2 WHERE id = ?1",
        params![id, offset_hours.clamp(-12, 12)],
    )?;
    Ok(())
}

pub fn delete_epg_source(id: i64) -> Result<()> {
    let stored: Option<String> = db()
        .lock()
        .query_row(
            "SELECT stored_path FROM epg_sources WHERE id = ?1",
            [id],
            |r| r.get(0),
        )
        .optional()
        .ok()
        .flatten()
        .flatten();
    {
        let mut conn = db().lock();
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM epg_programmes WHERE source_id = ?1", [id])?;
        tx.execute("DELETE FROM epg_channels WHERE source_id = ?1", [id])?;
        tx.execute("DELETE FROM epg_sources WHERE id = ?1", [id])?;
        tx.commit()?;
    }
    if let Some(p) = stored {
        crate::store::remove_managed_file(Path::new(&p), &crate::store::epg_store_dir());
    }
    Ok(())
}

fn epg_ext(path_or_url: &str, bytes: &[u8]) -> &'static str {
    let is_gz = (bytes.len() >= 2 && bytes[0] == 0x1f && bytes[1] == 0x8b)
        || path_or_url.to_ascii_lowercase().contains(".xml.gz");
    if is_gz { "xml.gz" } else { "xml" }
}

fn set_epg_stored_path(id: i64, stored_path: &str) {
    let _ = db().lock().execute(
        "UPDATE epg_sources SET stored_path = ?2 WHERE id = ?1",
        params![id, stored_path],
    );
}

/// Saves parsed XMLTV data into SQLite for `source_id` and prunes expired programmes.
pub fn save_parsed_epg(source_id: i64, parsed: &ParsedXmltv) -> Result<usize> {
    let mut conn = db().lock();
    save_parsed_epg_in(&mut conn, source_id, parsed, now_unix())
}

pub(crate) fn save_parsed_epg_in(
    conn: &mut Connection,
    source_id: i64,
    parsed: &ParsedXmltv,
    now_ts: i64,
) -> Result<usize> {
    let prune_before = now_ts - PAST_RETENTION_SECS;
    let tx = conn.transaction()?;
    tx.execute("DELETE FROM epg_channels WHERE source_id = ?1", [source_id])?;
    tx.execute("DELETE FROM epg_programmes WHERE source_id = ?1", [source_id])?;
    tx.execute("DELETE FROM epg_programmes WHERE stop_ts < ?1", [prune_before])?;

    {
        let mut ins_ch = tx.prepare(
            "INSERT OR REPLACE INTO epg_channels (source_id, xml_id, norm_id, display_name, norm_name)
             VALUES (?1, ?2, ?3, ?4, ?5)",
        )?;
        for ch in &parsed.channels {
            ins_ch.execute(params![
                source_id,
                ch.xml_id,
                norm_epg_key(&ch.xml_id),
                ch.display_name,
                fold_vietnamese(&ch.display_name),
            ])?;
        }
    }

    let mut kept = 0usize;
    {
        let mut ins_p = tx.prepare(
            "INSERT INTO epg_programmes (
                source_id, xml_channel_id, norm_channel_id, start_ts, stop_ts,
                title, search_title, description, category
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        )?;
        for p in &parsed.programmes {
            if p.stop_ts < prune_before {
                continue;
            }
            ins_p.execute(params![
                source_id,
                p.channel_id,
                norm_epg_key(&p.channel_id),
                p.start_ts,
                p.stop_ts,
                p.title,
                fold_vietnamese(&p.title),
                p.description,
                p.category,
            ])?;
            kept += 1;
        }
    }

    tx.execute(
        "UPDATE epg_sources SET updated_at = ?2, programme_count = ?3, last_error = NULL WHERE id = ?1",
        params![source_id, now_ts, kept as i64],
    )?;
    tx.commit()?;
    Ok(kept)
}

/// Downloads or reads an EPG source (`.xml` or `.xml.gz`), saves a managed local copy in
/// `<data_dir>/sources/epg/`, parses it, and indexes it into SQLite.
pub fn refresh_epg_source(src: &EpgSourceRecord) -> Result<EpgLoadSummary> {
    let bytes_res = if src.is_local {
        let local_path = src
            .stored_path
            .as_deref()
            .filter(|p| Path::new(p).is_file())
            .unwrap_or(&src.location);
        let p = Path::new(local_path);
        let meta = std::fs::metadata(p).with_context(|| format!("cannot read {}", p.display()))?;
        if meta.len() > MAX_EPG_BYTES {
            bail!("EPG file exceeds maximum size limit");
        }
        std::fs::read(p).with_context(|| format!("failed to read {}", p.display()))
    } else {
        crate::http::get_bytes_limited(&src.location, &[], MAX_EPG_BYTES)
            .with_context(|| format!("failed to fetch EPG {}", src.location))
    };

    let bytes = match bytes_res {
        Ok(b) => {
            // Persist managed snapshot inside `<data_dir>/sources/epg/`
            let epg_dir = crate::store::epg_store_dir();
            let already_managed = src.is_local
                && std::fs::canonicalize(Path::new(&src.location))
                    .ok()
                    .zip(std::fs::canonicalize(&epg_dir).ok())
                    .is_some_and(|(p, d)| p.starts_with(&d));
            if already_managed {
                if src.stored_path.is_none() {
                    set_epg_stored_path(src.id, &src.location);
                }
            } else if let Ok(saved) = crate::store::save_managed_file(
                &epg_dir,
                &src.location,
                &src.name,
                epg_ext(&src.location, &b),
                &b,
            ) {
                set_epg_stored_path(src.id, &saved.to_string_lossy());
            }
            b
        }
        Err(e) => {
            // If offline for a remote EPG, re-index from our local managed copy if present
            if !src.is_local
                && let Some(cached) = src
                    .stored_path
                    .as_deref()
                    .filter(|p| Path::new(p).is_file())
                && let Ok(cached_bytes) = std::fs::read(cached)
            {
                let min_stop = now_unix() - PAST_RETENTION_SECS;
                if let Ok(parsed) = parse_xmltv_bytes(&cached_bytes, min_stop) {
                    let _ = save_parsed_epg(src.id, &parsed);
                }
            }
            let _ = db().lock().execute(
                "UPDATE epg_sources SET last_error = ?2 WHERE id = ?1",
                params![src.id, e.to_string()],
            );
            return Err(e);
        }
    };

    let min_stop = now_unix() - PAST_RETENTION_SECS;
    let parsed = match parse_xmltv_bytes(&bytes, min_stop) {
        Ok(p) => p,
        Err(e) => {
            let _ = db().lock().execute(
                "UPDATE epg_sources SET last_error = ?2 WHERE id = ?1",
                params![src.id, e.to_string()],
            );
            return Err(e);
        }
    };

    let kept = save_parsed_epg(src.id, &parsed)?;
    Ok(EpgLoadSummary {
        source_name: src.name.clone(),
        channel_count: parsed.channels.len(),
        programme_count: kept,
    })
}

/// Imports a new EPG source from URL or local file into StreamTV's managed `<data_dir>/sources/epg/`
/// folder and immediately indexes it into SQLite.
pub fn import_epg_source(
    location: &str,
    name: Option<&str>,
    is_local: bool,
    offset_hours: i32,
) -> Result<EpgLoadSummary> {
    let trimmed = location.trim();
    if trimmed.is_empty() {
        bail!("empty EPG path or URL");
    }
    if !is_local {
        let u = url::Url::parse(trimmed).context("invalid EPG URL")?;
        if !matches!(u.scheme(), "http" | "https") || !u.has_host() {
            bail!("only http:// and https:// EPG URLs are supported");
        }
    }
    let display = name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            if is_local {
                Path::new(trimmed)
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "Local EPG".into())
            } else {
                url::Url::parse(trimmed)
                    .ok()
                    .and_then(|u| u.host_str().map(str::to_string))
                    .unwrap_or_else(|| "XMLTV EPG".into())
            }
        });

    // For local EPG files, copy into `<data_dir>/sources/epg/` first so we never read from the external source path again
    let final_location = if is_local {
        let p = Path::new(trimmed);
        let meta = std::fs::metadata(p).with_context(|| format!("cannot read {}", p.display()))?;
        if meta.len() > MAX_EPG_BYTES {
            bail!("EPG file exceeds maximum size limit");
        }
        let bytes = std::fs::read(p).with_context(|| format!("failed to read {}", p.display()))?;
        let epg_dir = crate::store::epg_store_dir();
        let already_managed = std::fs::canonicalize(p)
            .ok()
            .zip(std::fs::canonicalize(&epg_dir).ok())
            .is_some_and(|(cp, cd)| cp.starts_with(&cd));
        let managed = if already_managed {
            p.to_path_buf()
        } else {
            crate::store::save_managed_file(
                &epg_dir,
                trimmed,
                &display,
                epg_ext(trimmed, &bytes),
                &bytes,
            )?
        };
        managed.to_string_lossy().into_owned()
    } else {
        trimmed.to_string()
    };

    let id = upsert_epg_source(&display, &final_location, is_local, offset_hours)?;
    if is_local {
        set_epg_stored_path(id, &final_location);
    }
    let src = list_epg_sources()
        .into_iter()
        .find(|s| s.id == id)
        .context("EPG source disappeared")?;
    refresh_epg_source(&src)
}

/// Resolves matching `norm_channel_id`s in `epg_programmes` for a channel's `tvg_id` or display name.
fn resolve_epg_channel_ids(
    conn: &Connection,
    tvg_id: Option<&str>,
    channel_name: &str,
) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut push = |k: String| {
        if !k.is_empty() && seen.insert(k.clone()) {
            keys.push(k);
        }
    };
    if let Some(id) = tvg_id.map(norm_epg_key).filter(|s| !s.is_empty()) {
        push(id);
    }
    let norm_name = fold_vietnamese(channel_name);
    if !norm_name.is_empty()
        && let Ok(mut st) = conn.prepare(
            "SELECT DISTINCT norm_id FROM epg_channels WHERE norm_name = ?1 OR norm_id = ?1 LIMIT 4",
        )
        && let Ok(rows) = st.query_map([&norm_name], |r| r.get::<_, String>(0))
    {
        for id in rows.flatten() {
            push(id);
        }
    }
    keys
}

/// Returns the current (`Now`) and upcoming (`Next`) programmes for a channel at `now_ts`,
/// applying both global and per-source timezone offsets.
pub fn now_next_for_channel(
    tvg_id: Option<&str>,
    channel_name: &str,
    global_offset_hours: i32,
) -> NowNext {
    let conn = db().lock();
    now_next_for_channel_in(&conn, tvg_id, channel_name, now_unix(), global_offset_hours)
}

pub(crate) fn now_next_for_channel_in(
    conn: &Connection,
    tvg_id: Option<&str>,
    channel_name: &str,
    now_ts: i64,
    global_offset_hours: i32,
) -> NowNext {
    let ids = resolve_epg_channel_ids(conn, tvg_id, channel_name);
    if ids.is_empty() {
        return NowNext::default();
    }
    let g_off = i64::from(global_offset_hours) * 3600;
    for cid in ids {
        let Ok(mut st) = conn.prepare(
            "SELECT p.xml_channel_id, p.start_ts + (s.offset_hours * 3600) + ?2 AS adj_start,
                    p.stop_ts + (s.offset_hours * 3600) + ?2 AS adj_stop,
                    p.title, p.description, p.category
             FROM epg_programmes p
             JOIN epg_sources s ON s.id = p.source_id
             WHERE s.enabled = 1
               AND p.norm_channel_id = ?1
               AND (p.stop_ts + (s.offset_hours * 3600) + ?2) > ?3
             ORDER BY adj_start ASC
             LIMIT 4",
        ) else {
            continue;
        };
        let progs: Vec<EpgProgramme> = st
            .query_map(params![cid, g_off, now_ts], |r| {
                Ok(EpgProgramme {
                    channel_id: r.get(0)?,
                    start_ts: r.get(1)?,
                    stop_ts: r.get(2)?,
                    title: r.get(3)?,
                    description: r.get(4)?,
                    category: r.get(5)?,
                })
            })
            .map(|rows| rows.filter_map(Result::ok).collect())
            .unwrap_or_default();
        if !progs.is_empty() {
            let mut out = NowNext::default();
            for p in progs {
                if p.is_live_at(now_ts) && out.now.is_none() {
                    out.now = Some(p);
                } else if p.start_ts >= now_ts && out.next.is_none() {
                    out.next = Some(p);
                }
            }
            if out.now.is_some() || out.next.is_some() {
                return out;
            }
        }
    }
    NowNext::default()
}

/// Batch lookup of currently airing programmes keyed by `norm_channel_id` and `norm_display_name`
/// so the virtualized TV sidebar renders EPG Now titles in O(1) without per-row SQLite queries!
pub fn current_programmes_map(global_offset_hours: i32) -> HashMap<String, EpgProgramme> {
    let conn = db().lock();
    let now_ts = now_unix();
    let g_off = i64::from(global_offset_hours) * 3600;
    let mut map: HashMap<String, EpgProgramme> = HashMap::new();
    let Ok(mut st) = conn.prepare(
        "SELECT p.norm_channel_id, p.xml_channel_id,
                p.start_ts + (s.offset_hours * 3600) + ?1 AS adj_start,
                p.stop_ts + (s.offset_hours * 3600) + ?1 AS adj_stop,
                p.title, p.description, p.category,
                c.norm_name
         FROM epg_programmes p
         JOIN epg_sources s ON s.id = p.source_id
         LEFT JOIN epg_channels c ON c.source_id = p.source_id AND c.norm_id = p.norm_channel_id
         WHERE s.enabled = 1
           AND (p.start_ts + (s.offset_hours * 3600) + ?1) <= ?2
           AND (p.stop_ts + (s.offset_hours * 3600) + ?1) > ?2",
    ) else {
        return map;
    };
    if let Ok(rows) = st.query_map(params![g_off, now_ts], |r| {
        Ok((
            r.get::<_, String>(0)?,
            EpgProgramme {
                channel_id: r.get(1)?,
                start_ts: r.get(2)?,
                stop_ts: r.get(3)?,
                title: r.get(4)?,
                description: r.get(5)?,
                category: r.get(6)?,
            },
            r.get::<_, Option<String>>(7)?,
        ))
    }) {
        for (norm_id, prog, norm_name) in rows.flatten() {
            if let Some(nn) = norm_name
                && !nn.is_empty()
            {
                map.entry(format!("name:{nn}")).or_insert_with(|| prog.clone());
            }
            map.entry(format!("id:{norm_id}")).or_insert(prog);
        }
    }
    map
}

/// Looks up a channel's currently airing programme in the preloaded map from `current_programmes_map`.
pub fn lookup_in_map<'a>(
    map: &'a HashMap<String, EpgProgramme>,
    tvg_id: Option<&str>,
    channel_name: &str,
) -> Option<&'a EpgProgramme> {
    if let Some(id) = tvg_id.map(norm_epg_key).filter(|s| !s.is_empty())
        && let Some(p) = map.get(&format!("id:{id}"))
    {
        return Some(p);
    }
    let nn = fold_vietnamese(channel_name);
    map.get(&format!("name:{nn}"))
        .or_else(|| map.get(&format!("id:{nn}")))
}

/// Returns the schedule for a single channel around today (`now - 4h` .. `now + 24h`).
pub fn schedule_for_channel(
    tvg_id: Option<&str>,
    channel_name: &str,
    global_offset_hours: i32,
) -> Vec<EpgProgramme> {
    let conn = db().lock();
    let ids = resolve_epg_channel_ids(&conn, tvg_id, channel_name);
    if ids.is_empty() {
        return Vec::new();
    }
    let now_ts = now_unix();
    let window_start = now_ts - 4 * 3600;
    let window_end = now_ts + 24 * 3600;
    let g_off = i64::from(global_offset_hours) * 3600;
    for cid in ids {
        let Ok(mut st) = conn.prepare(
            "SELECT p.xml_channel_id,
                    p.start_ts + (s.offset_hours * 3600) + ?2 AS adj_start,
                    p.stop_ts + (s.offset_hours * 3600) + ?2 AS adj_stop,
                    p.title, p.description, p.category
             FROM epg_programmes p
             JOIN epg_sources s ON s.id = p.source_id
             WHERE s.enabled = 1
               AND p.norm_channel_id = ?1
               AND (p.stop_ts + (s.offset_hours * 3600) + ?2) >= ?3
               AND (p.start_ts + (s.offset_hours * 3600) + ?2) <= ?4
             ORDER BY adj_start ASC
             LIMIT 120",
        ) else {
            continue;
        };
        let rows: Vec<EpgProgramme> = st
            .query_map(params![cid, g_off, window_start, window_end], |r| {
                Ok(EpgProgramme {
                    channel_id: r.get(0)?,
                    start_ts: r.get(1)?,
                    stop_ts: r.get(2)?,
                    title: r.get(3)?,
                    description: r.get(4)?,
                    category: r.get(5)?,
                })
            })
            .map(|r| r.filter_map(Result::ok).collect())
            .unwrap_or_default();
        if !rows.is_empty() {
            return rows;
        }
    }
    Vec::new()
}

/// Searches upcoming/live programmes across all enabled EPG sources (accent-insensitive).
pub fn search_programmes(query: &str, global_offset_hours: i32) -> Vec<EpgProgramme> {
    let folded = fold_vietnamese(query);
    if folded.is_empty() {
        return Vec::new();
    }
    let conn = db().lock();
    let now_ts = now_unix();
    let g_off = i64::from(global_offset_hours) * 3600;
    let like = format!("%{folded}%");
    let Ok(mut st) = conn.prepare(
        "SELECT p.xml_channel_id,
                p.start_ts + (s.offset_hours * 3600) + ?2 AS adj_start,
                p.stop_ts + (s.offset_hours * 3600) + ?2 AS adj_stop,
                p.title, p.description, p.category
         FROM epg_programmes p
         JOIN epg_sources s ON s.id = p.source_id
         WHERE s.enabled = 1
           AND p.search_title LIKE ?1
           AND (p.stop_ts + (s.offset_hours * 3600) + ?2) > ?3
         ORDER BY adj_start ASC
         LIMIT 80",
    ) else {
        return Vec::new();
    };
    st.query_map(params![like, g_off, now_ts], |r| {
        Ok(EpgProgramme {
            channel_id: r.get(0)?,
            start_ts: r.get(1)?,
            stop_ts: r.get(2)?,
            title: r.get(3)?,
            description: r.get(4)?,
            category: r.get(5)?,
        })
    })
    .map(|r| r.filter_map(Result::ok).collect())
    .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use std::io::Write;

    #[test]
    fn parses_xmltv_timestamps_with_positive_negative_and_utc_offsets() {
        // 20:00:00 +0700 == 13:00:00 UTC == 08:00:00 -0500
        let vn = parse_xmltv_time("20261223200000 +0700").unwrap();
        let us = parse_xmltv_time("20261223080000 -0500").unwrap();
        let utc = parse_xmltv_time("20261223130000 Z").unwrap();
        assert_eq!(vn, utc);
        assert_eq!(us, utc);
    }

    #[test]
    fn parses_gzipped_xmltv_looks_up_now_next_and_prunes_old_entries() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<tv>
  <channel id="vtv1hd">
    <display-name>VTV1</display-name>
  </channel>
  <programme start="20261220000000 +0700" stop="20261220010000 +0700" channel="vtv1hd">
    <title>Old Expired Show</title>
  </programme>
  <programme start="20261223190000 +0700" stop="20261223200000 +0700" channel="vtv1hd">
    <title>Thời sự 19h &amp; Tin tức</title>
    <desc>Bản tin thời sự tổng hợp trong ngày.</desc>
    <category>News</category>
  </programme>
  <programme start="20261223200000 +0700" stop="20261223210000 +0700" channel="vtv1hd">
    <title>Phim truyện tối</title>
  </programme>
</tv>"#;

        // Compress to gzip and parse through `parse_xmltv_bytes`
        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        gz.write_all(xml.as_bytes()).unwrap();
        let compressed = gz.finish().unwrap();

        let now_ts = parse_xmltv_time("20261223193000 +0700").unwrap();
        let parsed = parse_xmltv_bytes(&compressed, now_ts - PAST_RETENTION_SECS).unwrap();
        assert_eq!(parsed.channels.len(), 1);
        assert_eq!(parsed.programmes.len(), 2); // expired show from Dec 20 pruned!

        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(EPG_TABLES).unwrap();
        let sid = upsert_epg_source_in(&conn, "VNEPG", "https://vnepg.site/epg.xml", false, 0).unwrap();
        let kept = save_parsed_epg_in(&mut conn, sid, &parsed, now_ts).unwrap();
        assert_eq!(kept, 2);

        // Lookup by tvg-id
        let nn = now_next_for_channel_in(&conn, Some("vtv1hd"), "VTV1", now_ts, 0);
        assert_eq!(nn.now.as_ref().unwrap().title, "Thời sự 19h & Tin tức");
        assert!((nn.now.as_ref().unwrap().progress_at(now_ts) - 0.5).abs() < 0.01);
        assert_eq!(nn.next.as_ref().unwrap().title, "Phim truyện tối");

        // Lookup by normalized display name when tvg-id is absent
        let nn_by_name = now_next_for_channel_in(&conn, None, "VTV1", now_ts, 0);
        assert_eq!(nn_by_name.now.as_ref().unwrap().title, "Thời sự 19h & Tin tức");

        // Global offset (+1h shifts 19:00..20:00 to 20:00..21:00, so at 19:30 it's Upcoming/Next)
        let nn_shifted = now_next_for_channel_in(&conn, Some("vtv1hd"), "VTV1", now_ts, 1);
        assert!(nn_shifted.now.is_none());
        assert_eq!(nn_shifted.next.as_ref().unwrap().title, "Thời sự 19h & Tin tức");
    }

    #[test]
    fn extracts_relative_and_absolute_xmltv_links_from_directory_html() {
        // Apache autoindex style (e.g. https://epg.lat/files/)
        let autoindex = r#"<html><body>
            <a href="../">Parent Directory</a>
            <a href="vietnam.xml.gz">vietnam.xml.gz</a>
            <a href="epg_vn.xml">epg_vn.xml</a>
            <a href="readme.txt">readme.txt</a>
        </body></html>"#;
        let lat = extract_xmltv_links(autoindex, "https://epg.lat/files/");
        assert_eq!(lat.len(), 2);
        assert!(lat.iter().any(|e| e.url == "https://epg.lat/files/vietnam.xml.gz" && e.is_gzip));
        assert!(lat.iter().any(|e| e.url == "https://epg.lat/files/epg_vn.xml" && !e.is_gzip));

        // Guides table / copy-input / bare text style (e.g. open-epg.com & iptv-epg.org)
        let guides = r#"<table>
            <tr><td>Vietnam</td><td><input value="https://www.open-epg.com/files/vietnam1.xml.gz"></td></tr>
            <tr><td>VN</td><td>https://iptv-epg.org/files/epg-vn.xml.gz</td></tr>
            <tr><td>Dup</td><td><a href="https://www.open-epg.com/files/vietnam1.xml.gz">DL</a></td></tr>
        </table>"#;
        let found = extract_xmltv_links(guides, "https://www.open-epg.com/app/guides.php");
        assert_eq!(found.len(), 2);
        assert!(found.iter().any(|e| e.url == "https://www.open-epg.com/files/vietnam1.xml.gz"));
        assert!(found.iter().any(|e| e.url == "https://iptv-epg.org/files/epg-vn.xml.gz"));
    }

    #[test]
    fn copies_local_epg_to_managed_storage_and_cleans_up_on_delete() {
        let orig = std::env::temp_dir().join(format!(
            "streamtv-epg-orig-{}.xml",
            std::process::id()
        ));
        let now_str = Utc::now().format("%Y%m%d%H%M%S +0000").to_string();
        let stop_str = (Utc::now() + chrono::Duration::hours(2))
            .format("%Y%m%d%H%M%S +0000")
            .to_string();
        let xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><tv>
            <channel id="vtv_local"><display-name>VTV Local</display-name></channel>
            <programme start="{now_str}" stop="{stop_str}" channel="vtv_local"><title>Live Test</title></programme>
            </tv>"#
        );
        std::fs::write(&orig, xml).unwrap();

        let sum = import_epg_source(&orig.to_string_lossy(), Some("LocalEPGTest"), true, 0).unwrap();
        assert_eq!(sum.programme_count, 1);

        // Delete original file — StreamTV must still refresh from its managed copy!
        std::fs::remove_file(&orig).unwrap();
        let src = list_epg_sources()
            .into_iter()
            .find(|s| s.name == "LocalEPGTest")
            .expect("saved epg source");
        let stored = src.stored_path.as_deref().expect("stored_path set");
        assert!(Path::new(stored).is_file());
        assert!(Path::new(stored).starts_with(crate::store::epg_store_dir()));

        let refreshed = refresh_epg_source(&src).unwrap();
        assert_eq!(refreshed.programme_count, 1);

        let stored_path = std::path::PathBuf::from(stored);
        delete_epg_source(src.id).unwrap();
        assert!(!stored_path.exists());
    }
}

