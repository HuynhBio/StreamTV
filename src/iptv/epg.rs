//! XMLTV (`.xml` and `.xml.gz`) Electronic Program Guide parser, SQLite indexer, and Now/Next lookup.
use crate::iptv::merge::fold_vietnamese;
use crate::store::db;
use anyhow::{Context, Result, bail};
use chrono::{NaiveDate, TimeZone, Utc};
use flate2::read::MultiGzDecoder;
use quick_xml::Reader;
use quick_xml::events::Event;
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Cursor, Read};
use std::path::Path;

/// Maximum compressed or uncompressed EPG download size (64 MiB).
pub const MAX_EPG_BYTES: u64 = 64 * 1024 * 1024;
/// Retention window for past programmes before automatic pruning (24 hours).
const PAST_RETENTION_SECS: i64 = 24 * 3600;

/// Curated EPG directory/index web pages that list downloadable `.xml` / `.xml.gz` guides.
#[derive(Clone, Copy, Debug)]
pub struct EpgDirectory {
    pub name: &'static str,
    pub url: &'static str,
}

pub const BUILTIN_EPG_DIRECTORIES: &[EpgDirectory] = &[
    EpgDirectory {
        name: "Lịch Phát Sóng VN",
        url: "https://lichphatsong.io.vn",
    },
    EpgDirectory {
        name: "Open-EPG",
        url: "https://www.open-epg.com/app/guides.php",
    },
    EpgDirectory {
        name: "IPTV-EPG.org",
        url: "https://iptv-epg.org/guides",
    },
    EpgDirectory {
        name: "Free-EPG.de",
        url: "https://free-epg.de/",
    },
    EpgDirectory {
        name: "EPG.pw",
        url: "https://epg.pw/xmltv.html?lang=en",
    },
    EpgDirectory {
        name: "EPG.lat",
        url: "https://epg.lat/",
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

fn is_non_epg_xml_filename(fname_lower: &str) -> bool {
    matches!(
        fname_lower,
        "sitemap.xml"
            | "sitemap.xml.gz"
            | "sitemap_index.xml"
            | "sitemap-index.xml"
            | "rss.xml"
            | "feed.xml"
            | "atom.xml"
            | "opensearch.xml"
            | "browserconfig.xml"
            | "crossdomain.xml"
            | "rsd.xml"
            | "wlwmanifest.xml"
            | "manifest.xml"
    ) || fname_lower.starts_with("sitemap")
}

fn is_xmltv_url_path(candidate: &str) -> Option<bool> {
    let before_q = candidate.split(&['?', '#'][..]).next().unwrap_or(candidate);
    let lower = before_q.to_ascii_lowercase();
    let is_gz = if lower.ends_with(".xml.gz") {
        true
    } else if lower.ends_with(".xml") {
        false
    } else {
        return None;
    };
    let fname = lower.rsplit('/').next().unwrap_or(&lower);
    if fname.len() <= if is_gz { 7 } else { 4 } || is_non_epg_xml_filename(fname) {
        return None;
    }
    Some(is_gz)
}

fn friendly_epg_name(u: &url::Url) -> String {
    let segs: Vec<&str> = u
        .path_segments()
        .map(|s| s.filter(|p| !p.is_empty()).collect())
        .unwrap_or_default();
    let fname = segs.last().copied().unwrap_or("epg");
    let stem = fname
        .strip_suffix(".xml.gz")
        .or_else(|| fname.strip_suffix(".XML.GZ"))
        .or_else(|| fname.strip_suffix(".xml"))
        .or_else(|| fname.strip_suffix(".XML"))
        .unwrap_or(fname);
    let clean = stem.replace(['_', '-'], " ").trim().to_string();
    if clean.is_empty() {
        return u.host_str().unwrap_or("XMLTV EPG").to_string();
    }
    if segs.len() >= 2 {
        let parent = segs[segs.len() - 2];
        let parent_low = parent.to_ascii_lowercase();
        if !matches!(
            parent_low.as_str(),
            "files" | "epg" | "xmltv" | "api" | "epgshare01" | "app"
        ) {
            return format!("{parent} · {clean}");
        }
    }
    clean
}

/// Extracts all unique `.xml` and `.xml.gz` EPG URLs from an HTML directory/index page,
/// supporting `<a href=...>`, `<input value=...>`, `data-url=...`, `title=...`,
/// root-relative `/.../*.xml(.gz)` paths, and bare `http(s)://` URLs.
pub fn extract_xmltv_links(html: &str, base_url: &str) -> Vec<DiscoveredEpg> {
    let Ok(base) = url::Url::parse(base_url.trim()) else {
        return Vec::new();
    };
    let mut seen: HashSet<String> = HashSet::new();
    let mut out: Vec<DiscoveredEpg> = Vec::new();

    let mut consider = |raw: &str| {
        let trimmed = raw.trim().trim_matches(&['"', '\'', '(', ')', ',', ';'][..]);
        if trimmed.is_empty()
            || trimmed.chars().any(char::is_whitespace)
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

    // 1. Scan common HTML attribute values (`href=`, `value=`, `data-url=`, `data-clipboard-text=`, `title=`)
    let lower_html = html.to_ascii_lowercase();
    for attr in [
        "href=",
        "value=",
        "data-url=",
        "data-clipboard-text=",
        "title=",
    ] {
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

    // 3. Scan root-relative `/path/to/file.xml` or `/path/to/file.xml.gz` paths inside tags/JSON/code blocks
    let bytes = html.as_bytes();
    let mut pos = 0usize;
    while let Some(rel) = lower_html[pos..].find(".xml") {
        let xml_start = pos + rel;
        let mut xml_end = xml_start + 4;
        if lower_html[xml_end..].starts_with(".gz") {
            xml_end += 3;
        }
        // Ensure `.xml` / `.xml.gz` ends at a clean delimiter (not e.g. `.xmlrpc` or `.xmltv`)
        let next_ok = bytes.get(xml_end).is_none_or(|&b| {
            !(b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        });
        if next_ok {
            let mut start = xml_start;
            while start > 0 {
                let b = bytes[start - 1];
                if b.is_ascii_alphanumeric()
                    || matches!(b, b'/' | b'.' | b'_' | b'-' | b'~' | b'%' | b'+')
                {
                    start -= 1;
                } else {
                    break;
                }
            }
            // Only pick clean root-relative paths (not part of an already-scanned `http://...`)
            let preceded_by_colon = start > 0 && bytes[start - 1] == b':';
            if !preceded_by_colon && bytes[start] == b'/' && bytes.get(start + 1) != Some(&b'/') {
                consider(&html[start..xml_end]);
            }
        }
        pos = xml_end;
    }

    out.sort_by_key(|a| a.name.to_ascii_lowercase());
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

#[cfg(test)]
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
    pub title: gpui::SharedString,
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

#[cfg(test)]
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
    let offset_secs: i64 = if tz_part.is_empty()
        || tz_part.eq_ignore_ascii_case("Z")
        || tz_part.eq_ignore_ascii_case("UTC")
    {
        0
    } else if tz_part.starts_with('+') || tz_part.starts_with('-') {
        let sign = if tz_part.starts_with('-') { -1i64 } else { 1i64 };
        let rest = &tz_part[1..];
        let (oh, om) = if let Some((h_s, m_s)) = rest.split_once(':') {
            (
                h_s.get(..2).and_then(|s| s.parse::<i64>().ok())?,
                m_s.get(..2).and_then(|s| s.parse::<i64>().ok())?,
            )
        } else if rest.len() >= 4 {
            (rest.get(0..2)?.parse().ok()?, rest.get(2..4)?.parse().ok()?)
        } else if rest.len() >= 2 {
            (rest.get(0..2)?.parse().ok()?, 0)
        } else {
            return None;
        };
        if oh > 14 || om >= 60 {
            return None;
        }
        sign * (oh * 3600 + om * 60)
    } else {
        0
    };

    Some(base_utc - offset_secs)
}

const MAX_DECOMPRESSED_XMLTV_BYTES: u64 = 128 * 1024 * 1024;

/// Wraps a `Read` stream and fails with `InvalidData` once total bytes read exceed `limit`.
struct BoundedReader<R> {
    inner: R,
    read: u64,
    limit: u64,
}

impl<R: Read> BoundedReader<R> {
    fn new(inner: R, limit: u64) -> Self {
        Self {
            inner,
            read: 0,
            limit,
        }
    }
}

impl<R: Read> Read for BoundedReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.read = self.read.saturating_add(n as u64);
        if self.read > self.limit {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!(
                    "decompressed XMLTV payload exceeds {} byte safety limit",
                    self.limit
                ),
            ));
        }
        Ok(n)
    }
}

/// Streams XMLTV (`.xml` or `.xml.gz`) directly from `reader` into SQLite for `source_id`
/// inside a single transaction, never materializing the full decompressed XML or programme list
/// in memory. Returns `(channel_count, programme_count)`.
///
/// Rolls back cleanly if the decompressed stream exceeds `MAX_DECOMPRESSED_XMLTV_BYTES` or
/// contains zero active programmes.
pub fn stream_xmltv_into_db<R: BufRead>(
    reader: R,
    conn: &mut Connection,
    source_id: i64,
    min_stop_ts: i64,
) -> Result<(usize, usize)> {
    stream_xmltv_into_db_with_limit(
        reader,
        conn,
        source_id,
        min_stop_ts,
        now_unix(),
        MAX_DECOMPRESSED_XMLTV_BYTES,
    )
}

pub(crate) fn stream_xmltv_into_db_with_limit<R: BufRead>(
    mut reader: R,
    conn: &mut Connection,
    source_id: i64,
    min_stop_ts: i64,
    now_ts: i64,
    max_decompressed_bytes: u64,
) -> Result<(usize, usize)> {
    let head = reader.fill_buf().context("failed to read XMLTV header")?;
    let is_gz = head.len() >= 2 && head[0] == 0x1f && head[1] == 0x8b;
    let tx = conn.transaction()?;
    let counts = if is_gz {
        let gz = MultiGzDecoder::new(reader);
        let bounded = BoundedReader::new(gz, max_decompressed_bytes);
        let xml_buf = BufReader::with_capacity(64 * 1024, bounded);
        stream_xmltv_events_tx(xml_buf, &tx, source_id, min_stop_ts, now_ts)?
    } else {
        let bounded = BoundedReader::new(reader, max_decompressed_bytes);
        let xml_buf = BufReader::with_capacity(64 * 1024, bounded);
        stream_xmltv_events_tx(xml_buf, &tx, source_id, min_stop_ts, now_ts)?
    };
    tx.commit()?;
    Ok(counts)
}

fn stream_xmltv_events_tx<R: BufRead>(
    xml_reader: R,
    tx: &rusqlite::Transaction<'_>,
    source_id: i64,
    min_stop_ts: i64,
    now_ts: i64,
) -> Result<(usize, usize)> {
    tx.execute("DELETE FROM epg_channels WHERE source_id = ?1", [source_id])?;
    tx.execute(
        "DELETE FROM epg_programmes WHERE source_id = ?1",
        [source_id],
    )?;
    tx.execute(
        "DELETE FROM epg_programmes WHERE stop_ts < ?1",
        [min_stop_ts],
    )?;

    let mut ins_ch = tx.prepare_cached(
        "INSERT OR REPLACE INTO epg_channels (source_id, xml_id, norm_id, display_name, norm_name)
         VALUES (?1, ?2, ?3, ?4, ?5)",
    )?;
    let mut ins_p = tx.prepare_cached(
        "INSERT INTO epg_programmes (
            source_id, xml_channel_id, norm_channel_id, start_ts, stop_ts,
            title, search_title, description, category
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
    )?;

    let mut reader = Reader::from_reader(xml_reader);
    let mut buf = Vec::with_capacity(4096);
    let mut cur_channel_id: Option<String> = None;
    let mut cur_channel_name: Option<String> = None;
    let mut cur_prog: Option<EpgProgramme> = None;
    let mut text_field: Option<u8> = None; // 1=DisplayName, 2=Title, 3=Desc, 4=Category
    let mut text_buf = String::with_capacity(256);
    let mut channel_count = 0usize;
    let mut kept_programmes = 0usize;

    loop {
        buf.clear();
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) => match e.name().as_ref() {
                b"channel" => {
                    cur_channel_id = attr_str(e, b"id");
                    cur_channel_name = None;
                }
                b"display-name" if cur_channel_id.is_some() => {
                    text_field = Some(1);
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
                            title: gpui::SharedString::default(),
                            description: None,
                            category: None,
                        });
                    } else {
                        cur_prog = None;
                    }
                }
                b"title" if cur_prog.is_some() => {
                    text_field = Some(2);
                    text_buf.clear();
                }
                b"desc" if cur_prog.is_some() => {
                    text_field = Some(3);
                    text_buf.clear();
                }
                b"category" if cur_prog.is_some() => {
                    text_field = Some(4);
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
                        ins_ch.execute(params![
                            source_id,
                            id,
                            norm_epg_key(&id),
                            name,
                            fold_vietnamese(&name),
                        ])?;
                        channel_count += 1;
                    }
                    text_field = None;
                    text_buf.clear();
                }
                b"programme" => {
                    if let Some(prog) = cur_prog.take()
                        && !prog.title.is_empty()
                    {
                        ins_p.execute(params![
                            source_id,
                            prog.channel_id,
                            norm_epg_key(&prog.channel_id),
                            prog.start_ts,
                            prog.stop_ts,
                            prog.title.as_ref(),
                            fold_vietnamese(&prog.title),
                            prog.description,
                            prog.category,
                        ])?;
                        kept_programmes += 1;
                    }
                    text_field = None;
                    text_buf.clear();
                }
                b"display-name" | b"title" | b"desc" | b"category" => {
                    if let Some(field) = text_field.take() {
                        let text = text_buf.trim().to_string();
                        if !text.is_empty() {
                            match field {
                                1 => {
                                    if cur_channel_name.is_none() {
                                        cur_channel_name = Some(text);
                                    }
                                }
                                2 => {
                                    if let Some(p) = &mut cur_prog
                                        && p.title.is_empty()
                                    {
                                        p.title = text.into();
                                    }
                                }
                                3 => {
                                    if let Some(p) = &mut cur_prog
                                        && p.description.is_none()
                                    {
                                        p.description = Some(text);
                                    }
                                }
                                4 => {
                                    if let Some(p) = &mut cur_prog
                                        && p.category.is_none()
                                    {
                                        p.category = Some(text);
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    text_buf.clear();
                }
                _ => {}
            },
            Ok(Event::Eof) => break,
            Err(quick_xml::Error::Io(io_err)) => {
                return Err(anyhow::anyhow!("XMLTV read error: {io_err}"));
            }
            Err(_) => break,
            _ => {}
        }
    }

    drop(ins_ch);
    drop(ins_p);

    if kept_programmes == 0 {
        bail!("{}", crate::i18n::t("EPG source contains no programme data"));
    }

    tx.execute(
        "UPDATE epg_sources SET updated_at = ?2, programme_count = ?3, last_error = NULL WHERE id = ?1",
        params![source_id, now_ts, kept_programmes as i64],
    )?;
    Ok((channel_count, kept_programmes))
}

/// Decompresses single- or multi-member gzip bytes when the gzip magic header (`1f 8b`) is present,
/// failing explicitly if the uncompressed payload exceeds `MAX_DECOMPRESSED_XMLTV_BYTES`.
#[cfg(test)]
pub fn maybe_gunzip(bytes: &[u8]) -> Result<Vec<u8>> {
    if bytes.len() >= 2 && bytes[0] == 0x1f && bytes[1] == 0x8b {
        let mut decoder = MultiGzDecoder::new(bytes);
        let mut out = Vec::new();
        let cap = MAX_DECOMPRESSED_XMLTV_BYTES + 1;
        decoder
            .by_ref()
            .take(cap)
            .read_to_end(&mut out)
            .context("failed to decompress gzip XMLTV payload")?;
        if out.len() as u64 > MAX_DECOMPRESSED_XMLTV_BYTES {
            bail!(
                "decompressed XMLTV payload exceeds {} MiB safety limit",
                MAX_DECOMPRESSED_XMLTV_BYTES / (1024 * 1024)
            );
        }
        Ok(out)
    } else {
        Ok(bytes.to_vec())
    }
}

fn read_bounded_epg_file(path: &Path) -> Result<Vec<u8>> {
    let file = std::fs::File::open(path)
        .with_context(|| format!("cannot read {}", path.display()))?;
    let meta = file
        .metadata()
        .with_context(|| format!("cannot stat {}", path.display()))?;
    if !meta.is_file() {
        bail!("not a regular file: {}", path.display());
    }
    let mut out = Vec::new();
    file.take(MAX_EPG_BYTES.saturating_add(1))
        .read_to_end(&mut out)
        .with_context(|| format!("failed to read {}", path.display()))?;
    if out.len() as u64 > MAX_EPG_BYTES {
        bail!("EPG file exceeds maximum size limit");
    }
    Ok(out)
}

/// Parses XMLTV XML bytes (`.xml` or `.xml.gz`), skipping programmes that ended before `min_stop_ts`.
#[cfg(test)]
pub fn parse_xmltv_bytes(bytes: &[u8], min_stop_ts: i64) -> Result<ParsedXmltv> {
    let raw = maybe_gunzip(bytes)?;
    let xml = String::from_utf8_lossy(&raw);
    Ok(parse_xmltv_str(&xml, min_stop_ts))
}

/// Streaming XMLTV parser using `quick-xml`.
#[cfg(test)]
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
                            title: gpui::SharedString::default(),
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
                                        p.title = text.into();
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

#[cfg(test)]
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

/// Auto-discovers `url-tvg` / `x-tvg-url` links saved on M3U playlist sources, validates that each
/// new URL actually contains active XMLTV programme data, and imports valid ones. Blocking.
pub fn sync_epg_urls_from_playlists() -> usize {
    let candidates: Vec<(String, String)> = {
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
        let mut seen = HashSet::new();
        urls.into_iter()
            .filter(|(_, epg_url)| {
                let u = epg_url.trim();
                // Block automatic SSRF to loopback/metadata endpoints from untrusted playlists.
                if u.is_empty()
                    || !crate::http::is_non_loopback_http_url(u)
                    || !seen.insert(u.to_ascii_lowercase())
                {
                    return false;
                }
                let exists: bool = conn
                    .query_row(
                        "SELECT 1 FROM epg_sources WHERE location = ?1",
                        [u],
                        |_| Ok(true),
                    )
                    .optional()
                    .ok()
                    .flatten()
                    .unwrap_or(false);
                !exists
            })
            .collect()
    };

    let mut added = 0usize;
    for (src_name, epg_url) in candidates {
        if import_epg_source(&epg_url, Some(&format!("{src_name} EPG")), false, 0).is_ok() {
            added += 1;
        }
    }
    added
}

/// Age threshold (3 hours) after which an enabled EPG source is considered stale for auto-fetch
/// when opening a channel that has no active schedule data.
pub const AUTO_FETCH_STALE_SECS: i64 = 3 * 3600;

/// Returns `true` if there is any enabled EPG source that has never been fetched, has 0
/// programmes, or is older than `AUTO_FETCH_STALE_SECS`, OR if an enabled playlist declares
/// an un-imported `url-tvg`.
pub fn has_auto_fetch_candidates() -> bool {
    let now = now_unix();
    let conn = db().lock();

    let has_stale_epg = list_epg_sources_in(&conn).into_iter().any(|s| {
        s.enabled
            && (s.updated_at == 0
                || s.programme_count == 0
                || now.saturating_sub(s.updated_at) >= AUTO_FETCH_STALE_SECS)
    });
    if has_stale_epg {
        return true;
    }

    let Ok(mut st) = conn.prepare(
        "SELECT epg_url FROM sources WHERE enabled = 1 AND epg_url IS NOT NULL AND TRIM(epg_url) != ''",
    ) else {
        return false;
    };
    let urls: Vec<String> = st
        .query_map([], |r| r.get::<_, String>(0))
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default();
    urls.into_iter().any(|u| {
        let u = u.trim();
        if !crate::http::is_non_loopback_http_url(u) {
            return false;
        }
        let exists: bool = conn
            .query_row("SELECT 1 FROM epg_sources WHERE location = ?1", [u], |_| {
                Ok(true)
            })
            .optional()
            .ok()
            .flatten()
            .unwrap_or(false);
        !exists
    })
}

/// Automatically syncs any un-imported playlist `url-tvg` links and refreshes stale or empty
/// enabled EPG sources. Blocking — call on a background worker thread.
/// Returns `(updated_sources, total_programmes)`.
pub fn auto_fetch_missing_epg() -> (usize, usize) {
    let now = now_unix();
    let stale_sources: Vec<EpgSourceRecord> = list_epg_sources()
        .into_iter()
        .filter(|s| {
            s.enabled
                && (s.updated_at == 0
                    || s.programme_count == 0
                    || now.saturating_sub(s.updated_at) >= AUTO_FETCH_STALE_SECS)
        })
        .collect();

    let mut updated = 0usize;
    let mut progs = 0usize;
    for src in stale_sources {
        if let Ok(sum) = refresh_epg_source(&src) {
            updated += 1;
            progs += sum.programme_count;
        }
    }
    let synced = sync_epg_urls_from_playlists();
    (updated + synced, progs)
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
#[cfg(test)]
pub fn save_parsed_epg(source_id: i64, parsed: &ParsedXmltv) -> Result<usize> {
    let mut conn = db().lock();
    save_parsed_epg_in(&mut conn, source_id, parsed, now_unix())
}

#[cfg(test)]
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
                p.title.as_ref(),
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
        read_bounded_epg_file(Path::new(local_path))
    } else {
        crate::http::get_bytes_limited(&src.location, &[], MAX_EPG_BYTES)
            .with_context(|| format!("failed to fetch EPG {}", crate::http::redact_url(&src.location)))
    };

    let bytes = match bytes_res {
        Ok(b) => b,
        Err(e) => {
            // If offline for a remote EPG, re-index from our local managed copy if present
            if !src.is_local
                && let Some(cached) = src
                    .stored_path
                    .as_deref()
                    .filter(|p| Path::new(p).is_file())
                && let Ok(file) = std::fs::File::open(cached)
            {
                let min_stop = now_unix() - PAST_RETENTION_SECS;
                let mut conn = db().lock();
                let _ = stream_xmltv_into_db(BufReader::new(file), &mut conn, src.id, min_stop);
            }
            let _ = db().lock().execute(
                "UPDATE epg_sources SET last_error = ?2 WHERE id = ?1",
                params![src.id, crate::http::redact_url(&e.to_string())],
            );
            return Err(e);
        }
    };

    let min_stop = now_unix() - PAST_RETENTION_SECS;
    let stream_res = {
        let mut conn = db().lock();
        stream_xmltv_into_db(Cursor::new(&bytes), &mut conn, src.id, min_stop)
    };
    let (channel_count, kept) = match stream_res {
        Ok(counts) => counts,
        Err(e) => {
            let _ = db().lock().execute(
                "UPDATE epg_sources SET last_error = ?2 WHERE id = ?1",
                params![src.id, e.to_string()],
            );
            return Err(e);
        }
    };

    // Only persist/overwrite the managed snapshot once we know the payload has valid EPG data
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
        epg_ext(&src.location, &bytes),
        &bytes,
    ) {
        set_epg_stored_path(src.id, &saved.to_string_lossy());
    }

    drop(bytes);
    crate::store::reclaim_memory();

    Ok(EpgLoadSummary {
        source_name: src.name.clone(),
        channel_count,
        programme_count: kept,
    })
}

/// Imports a new EPG source from URL or local file into StreamTV's managed `<data_dir>/sources/epg/`
/// folder and immediately indexes it into SQLite.
///
/// Validates that the feed downloads/reads cleanly and contains at least one active XMLTV programme
/// before writing anything to disk or SQLite — empty or non-EPG sources are rejected without saving.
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

    // 1. Fetch/read compressed/raw bytes (bounded by MAX_EPG_BYTES).
    let bytes = if is_local {
        read_bounded_epg_file(Path::new(trimmed))?
    } else {
        crate::http::get_bytes_limited(trimmed, &[], MAX_EPG_BYTES)
            .with_context(|| format!("failed to fetch EPG {}", crate::http::redact_url(trimmed)))?
    };

    // 2. Stream-parse directly into SQLite inside a single transaction (no full-file decompression
    //    or Vec<EpgProgramme> in RAM). If the feed has 0 active programmes or exceeds safety limits,
    //    the transaction rolls back and nothing is saved to SQLite or managed storage.
    let min_stop = now_unix() - PAST_RETENTION_SECS;
    let now_ts = now_unix();
    let epg_dir = crate::store::epg_store_dir();
    let already_managed = is_local
        && std::fs::canonicalize(Path::new(trimmed))
            .ok()
            .zip(std::fs::canonicalize(&epg_dir).ok())
            .is_some_and(|(cp, cd)| cp.starts_with(&cd));

    let (id, channel_count, kept) = {
        let mut conn = db().lock();
        let tx = conn.transaction()?;
        let id = upsert_epg_source_in(&tx, &display, trimmed, is_local, offset_hours)?;
        let mut cursor = Cursor::new(&bytes);
        let head = cursor.fill_buf().context("failed to read XMLTV header")?;
        let is_gz = head.len() >= 2 && head[0] == 0x1f && head[1] == 0x8b;
        let (ch_count, prog_count) = if is_gz {
            let gz = MultiGzDecoder::new(cursor);
            let bounded = BoundedReader::new(gz, MAX_DECOMPRESSED_XMLTV_BYTES);
            let xml_buf = BufReader::with_capacity(64 * 1024, bounded);
            stream_xmltv_events_tx(xml_buf, &tx, id, min_stop, now_ts)?
        } else {
            let bounded = BoundedReader::new(cursor, MAX_DECOMPRESSED_XMLTV_BYTES);
            let xml_buf = BufReader::with_capacity(64 * 1024, bounded);
            stream_xmltv_events_tx(xml_buf, &tx, id, min_stop, now_ts)?
        };
        tx.commit()?;
        (id, ch_count, prog_count)
    };

    // 3. Payload verified & indexed — persist managed copy and update stored_path/location.
    let managed_path = if already_managed {
        Path::new(trimmed).to_path_buf()
    } else {
        crate::store::save_managed_file(
            &epg_dir,
            trimmed,
            &display,
            epg_ext(trimmed, &bytes),
            &bytes,
        )?
    };
    let managed_str = managed_path.to_string_lossy().into_owned();
    if is_local && !already_managed {
        let _ = db().lock().execute(
            "UPDATE epg_sources SET location = ?2, stored_path = ?2 WHERE id = ?1",
            params![id, managed_str],
        );
    } else {
        set_epg_stored_path(id, &managed_str);
    }

    drop(bytes);
    crate::store::reclaim_memory();

    Ok(EpgLoadSummary {
        source_name: display,
        channel_count,
        programme_count: kept,
    })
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
        let map_row = |r: &rusqlite::Row<'_>| -> rusqlite::Result<EpgProgramme> {
            Ok(EpgProgramme {
                channel_id: r.get(0)?,
                start_ts: r.get(1)?,
                stop_ts: r.get(2)?,
                title: r.get::<_, String>(3)?.into(),
                description: r.get(4)?,
                category: r.get(5)?,
            })
        };

        // Query `now` and `next` distinctly so overlapping multi-source `now` entries
        // can never crowd out the upcoming `next` programme.
        let now_prog = conn
            .prepare(
                "SELECT p.xml_channel_id, p.start_ts + (s.offset_hours * 3600) + ?2 AS adj_start,
                        p.stop_ts + (s.offset_hours * 3600) + ?2 AS adj_stop,
                        p.title, p.description, p.category
                 FROM epg_programmes p
                 JOIN epg_sources s ON s.id = p.source_id
                 WHERE s.enabled = 1
                   AND p.norm_channel_id = ?1
                   AND (p.start_ts + (s.offset_hours * 3600) + ?2) <= ?3
                   AND (p.stop_ts + (s.offset_hours * 3600) + ?2) > ?3
                 ORDER BY adj_start DESC
                 LIMIT 1",
            )
            .ok()
            .and_then(|mut st| st.query_row(params![&cid, g_off, now_ts], map_row).optional().ok().flatten());

        let next_prog = conn
            .prepare(
                "SELECT p.xml_channel_id, p.start_ts + (s.offset_hours * 3600) + ?2 AS adj_start,
                        p.stop_ts + (s.offset_hours * 3600) + ?2 AS adj_stop,
                        p.title, p.description, p.category
                 FROM epg_programmes p
                 JOIN epg_sources s ON s.id = p.source_id
                 WHERE s.enabled = 1
                   AND p.norm_channel_id = ?1
                   AND (p.start_ts + (s.offset_hours * 3600) + ?2) > ?3
                 ORDER BY adj_start ASC
                 LIMIT 1",
            )
            .ok()
            .and_then(|mut st| st.query_row(params![&cid, g_off, now_ts], map_row).optional().ok().flatten());

        if now_prog.is_some() || next_prog.is_some() {
            return NowNext {
                now: now_prog,
                next: next_prog,
            };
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
                title: r.get::<_, String>(4)?.into(),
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

/// Returns the index of the currently airing programme, or (if between slots) the first
/// upcoming programme ending after `now_ts`.
pub fn live_or_next_index(schedule: &[EpgProgramme], now_ts: i64) -> Option<usize> {
    schedule
        .iter()
        .position(|p| p.is_live_at(now_ts))
        .or_else(|| schedule.iter().position(|p| p.stop_ts > now_ts))
}

/// Deduplicates overlapping duplicate programme slots returned when multiple EPG sources cover
/// the same channel (matching start minute + normalized title).
fn dedupe_schedule(rows: Vec<EpgProgramme>) -> Vec<EpgProgramme> {
    let mut seen: HashSet<(i64, String)> = HashSet::with_capacity(rows.len());
    let mut out = Vec::with_capacity(rows.len());
    for p in rows {
        let key = (p.start_ts / 60, fold_vietnamese(&p.title));
        if seen.insert(key) {
            out.push(p);
        }
    }
    out
}

/// Returns the deduplicated schedule for a single channel around today (`now - 4h` .. `now + 36h`).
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
    let window_end = now_ts + 36 * 3600;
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
             LIMIT 160",
        ) else {
            continue;
        };
        let rows: Vec<EpgProgramme> = st
            .query_map(params![cid, g_off, window_start, window_end], |r| {
                Ok(EpgProgramme {
                    channel_id: r.get(0)?,
                    start_ts: r.get(1)?,
                    stop_ts: r.get(2)?,
                    title: r.get::<_, String>(3)?.into(),
                    description: r.get(4)?,
                    category: r.get(5)?,
                })
            })
            .map(|r| r.filter_map(Result::ok).collect())
            .unwrap_or_default();
        if !rows.is_empty() {
            return dedupe_schedule(rows);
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
            title: r.get::<_, String>(3)?.into(),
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

        // Root-relative code/title style (e.g. https://free-epg.de/) + filtering non-EPG XMLs
        let free_epg = r#"<html><head><link rel="sitemap" href="/sitemap.xml"><link href="/rss.xml"></head>
        <body>
            <code title="/api/epg/vn.xml.gz">/api/epg/vn.xml.gz</code>
            <code title="/api/epg/rytec/vn.xml.gz">/api/epg/rytec/vn.xml.gz</code>
            <button title="URL kopieren: /api/epg/de.xml.gz">Copy</button>
        </body></html>"#;
        let fe = extract_xmltv_links(free_epg, "https://free-epg.de/");
        assert_eq!(fe.len(), 3);
        assert!(fe.iter().any(|e| e.url == "https://free-epg.de/api/epg/vn.xml.gz" && e.name == "vn"));
        assert!(fe.iter().any(|e| e.url == "https://free-epg.de/api/epg/rytec/vn.xml.gz" && e.name == "rytec · vn"));
        assert!(fe.iter().any(|e| e.url == "https://free-epg.de/api/epg/de.xml.gz"));
        assert!(!fe.iter().any(|e| e.url.contains("sitemap.xml") || e.url.contains("rss.xml")));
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

    #[test]
    fn rejects_empty_or_non_epg_sources_without_saving() {
        // 1. HTML parking page (e.g. expired domain)
        let html_file = std::env::temp_dir().join(format!(
            "streamtv-epg-html-{}.xml",
            std::process::id()
        ));
        std::fs::write(&html_file, "<html><body><h1>This domain is for sale</h1></body></html>")
            .unwrap();
        let err = import_epg_source(&html_file.to_string_lossy(), Some("EmptyHtmlTest"), true, 0);
        let _ = std::fs::remove_file(&html_file);
        assert!(err.is_err());

        // 2. XMLTV with channels only and zero active programmes
        let empty_xml = std::env::temp_dir().join(format!(
            "streamtv-epg-empty-{}.xml",
            std::process::id()
        ));
        std::fs::write(
            &empty_xml,
            r#"<?xml version="1.0" encoding="UTF-8"?><tv><channel id="vtv1"><display-name>VTV1</display-name></channel></tv>"#,
        )
        .unwrap();
        let err2 = import_epg_source(&empty_xml.to_string_lossy(), Some("NoProgTest"), true, 0);
        let _ = std::fs::remove_file(&empty_xml);
        assert!(err2.is_err());

        // Neither source should have been saved to SQLite
        let after = list_epg_sources();
        assert!(!after.iter().any(|s| s.name == "EmptyHtmlTest" || s.name == "NoProgTest"));
    }

    #[test]
    fn finds_live_or_next_index_and_deduplicates_overlapping_schedule_slots() {
        let mk = |start: i64, stop: i64, title: &str| EpgProgramme {
            channel_id: "vtv1".into(),
            start_ts: start,
            stop_ts: stop,
            title: title.into(),
            description: None,
            category: None,
        };
        let raw = vec![
            mk(1000, 2000, "Bản tin cũ"),
            mk(2000, 3000, "Thời sự 19h"),
            mk(2000, 3000, "Thời sự 19h"), // duplicate from second EPG source
            mk(3000, 4000, "Phim truyện"),
        ];
        let deduped = dedupe_schedule(raw);
        assert_eq!(deduped.len(), 3);
        // During 2500 -> index 1 ("Thời sự 19h")
        assert_eq!(live_or_next_index(&deduped, 2500), Some(1));
        // Before first programme -> index 0
        assert_eq!(live_or_next_index(&deduped, 500), Some(0));
        // After all programmes -> None
        assert_eq!(live_or_next_index(&deduped, 5000), None);
    }

    #[test]
    fn parses_colon_tz_multi_member_gzip_and_now_next_with_many_overlapping_sources() {
        // Colon timezone offset (+07:00 == +0700)
        assert_eq!(
            parse_xmltv_time("20260101120000 +07:00"),
            parse_xmltv_time("20260101120000 +0700")
        );

        // Multi-member gzip concatenation
        use flate2::Compression;
        use flate2::write::GzEncoder;
        use std::io::Write;
        let mut gz = Vec::new();
        for part in [b"<tv><channel ".as_slice(), b"id=\"v1\"/></tv>".as_slice()] {
            let mut enc = GzEncoder::new(Vec::new(), Compression::fast());
            enc.write_all(part).unwrap();
            gz.extend_from_slice(&enc.finish().unwrap());
        }
        assert_eq!(maybe_gunzip(&gz).unwrap(), b"<tv><channel id=\"v1\"/></tv>");

        // 5 overlapping enabled EPG sources at `now` must still return `next`!
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(EPG_TABLES).unwrap();
        let now_ts = 2_000_000i64;
        for i in 1..=5 {
            let sid = upsert_epg_source_in(&conn, &format!("S{i}"), &format!("https://s{i}/epg.xml"), false, 0).unwrap();
            let parsed = ParsedXmltv {
                channels: vec![EpgChannelEntry {
                    xml_id: "vtv1".into(),
                    display_name: "VTV1".into(),
                }],
                programmes: vec![
                    EpgProgramme {
                        channel_id: "vtv1".into(),
                        start_ts: now_ts - 600,
                        stop_ts: now_ts + 600,
                        title: format!("Live {i}").into(),
                        description: None,
                        category: None,
                    },
                    EpgProgramme {
                        channel_id: "vtv1".into(),
                        start_ts: now_ts + 600,
                        stop_ts: now_ts + 3600,
                        title: "Upcoming Next".into(),
                        description: None,
                        category: None,
                    },
                ],
            };
            save_parsed_epg_in(&mut conn, sid, &parsed, now_ts).unwrap();
        }
        let nn = now_next_for_channel_in(&conn, Some("vtv1"), "VTV1", now_ts, 0);
        assert!(nn.now.is_some());
        assert_eq!(nn.next.as_ref().map(|p| p.title.as_str()), Some("Upcoming Next"));
    }

    #[test]
    fn test_streaming_xmltv_enforces_size_limit_and_rollback() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(EPG_TABLES).unwrap();
        let sid = upsert_epg_source_in(&conn, "StreamEPG", "https://stream/epg.xml.gz", false, 0)
            .unwrap();
        let now_ts = parse_xmltv_time("20261223193000 +0700").unwrap();
        let min_stop = now_ts - PAST_RETENTION_SECS;

        let valid_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<tv>
  <channel id="vtv1"><display-name>VTV1</display-name></channel>
  <programme start="20261223190000 +0700" stop="20261223200000 +0700" channel="vtv1">
    <title>Thời sự 19h</title>
  </programme>
  <programme start="20261223200000 +0700" stop="20261223210000 +0700" channel="vtv1">
    <title>Phim tối</title>
  </programme>
</tv>"#;
        let mut gz = GzEncoder::new(Vec::new(), Compression::fast());
        gz.write_all(valid_xml.as_bytes()).unwrap();
        let compressed = gz.finish().unwrap();

        let (ch_n, prog_n) =
            stream_xmltv_into_db_with_limit(Cursor::new(&compressed), &mut conn, sid, min_stop, now_ts, MAX_DECOMPRESSED_XMLTV_BYTES)
                .unwrap();
        assert_eq!(ch_n, 1);
        assert_eq!(prog_n, 2);

        // Now stream a payload that exceeds a tiny limit (64 bytes): must error AND roll back,
        // preserving the 2 existing programmes untouched!
        let err = stream_xmltv_into_db_with_limit(
            Cursor::new(&compressed),
            &mut conn,
            sid,
            min_stop,
            now_ts,
            64,
        );
        assert!(err.is_err());
        let count_after: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM epg_programmes WHERE source_id = ?1",
                [sid],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count_after, 2);
    }
}

