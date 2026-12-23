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

/// SQLite DDL for EPG sources, channel aliases, and indexed programmes.
pub const EPG_TABLES: &str = "\
CREATE TABLE IF NOT EXISTS epg_sources (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL,
    location TEXT NOT NULL UNIQUE,
    is_local INTEGER NOT NULL DEFAULT 0,
    enabled INTEGER NOT NULL DEFAULT 1,
    offset_hours INTEGER NOT NULL DEFAULT 0,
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
        "SELECT id, name, location, is_local, enabled, offset_hours, updated_at, programme_count, last_error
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
            updated_at: r.get(6)?,
            programme_count: r.get::<_, i64>(7)?.max(0) as usize,
            last_error: r.get(8)?,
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
    let mut conn = db().lock();
    let tx = conn.transaction()?;
    tx.execute("DELETE FROM epg_programmes WHERE source_id = ?1", [id])?;
    tx.execute("DELETE FROM epg_channels WHERE source_id = ?1", [id])?;
    tx.execute("DELETE FROM epg_sources WHERE id = ?1", [id])?;
    tx.commit()?;
    Ok(())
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

/// Downloads or reads an EPG source (`.xml` or `.xml.gz`), parses it, and indexes it into SQLite.
pub fn refresh_epg_source(src: &EpgSourceRecord) -> Result<EpgLoadSummary> {
    let bytes_res = if src.is_local {
        let p = Path::new(&src.location);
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
        Ok(b) => b,
        Err(e) => {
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

/// Imports a new EPG source from URL or local file and immediately indexes it.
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
    let id = upsert_epg_source(&display, trimmed, is_local, offset_hours)?;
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
}

