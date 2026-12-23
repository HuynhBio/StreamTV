//! Safe playlist loader for local `.m3u` / `.m3u8` / `.txt` files and remote HTTP(S) URLs.
use super::m3u::{ParseConfig, ParsedPlaylist, parse};
use super::merge::SourceMode;
use super::store as iptv_store;
use anyhow::{Context, Result, bail};
use std::path::Path;

/// Maximum playlist size accepted from a remote URL or local file (32 MiB).
pub const MAX_PLAYLIST_BYTES: u64 = 32 * 1024 * 1024;

/// Summary returned after loading/refreshing a playlist source.
#[derive(Clone, Debug)]
#[allow(dead_code)]
pub struct LoadSummary {
    pub source_id: i64,
    pub source_name: String,
    pub parsed_entries: usize,
    pub skipped_entries: usize,
    pub total_channels: usize,
}

/// Validates and loads a local `.m3u` / `.m3u8` / `.txt` playlist file into SQLite.
pub fn import_local_file(path: &Path, name: Option<&str>, mode: SourceMode) -> Result<LoadSummary> {
    let meta = std::fs::metadata(path)
        .with_context(|| format!("cannot read playlist file {}", path.display()))?;
    if !meta.is_file() {
        bail!("not a regular file: {}", path.display());
    }
    if meta.len() > MAX_PLAYLIST_BYTES {
        bail!(
            "playlist file exceeds maximum allowed size ({} MB)",
            MAX_PLAYLIST_BYTES / (1024 * 1024)
        );
    }
    let bytes = std::fs::read(path)
        .with_context(|| format!("failed to read {}", path.display()))?;
    let text = String::from_utf8_lossy(&bytes);
    let parsed = parse(
        &text,
        ParseConfig {
            is_remote: false,
            allow_multicast: true,
        },
    );
    let display_name = name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            path.file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "Playlist".to_string())
        });
    let location = path.to_string_lossy().into_owned();
    persist_parsed(&display_name, &location, true, mode, parsed)
}

/// Downloads and imports a remote HTTP(S) playlist URL with bounded size limit.
pub fn import_remote_url(url: &str, name: Option<&str>, mode: SourceMode) -> Result<LoadSummary> {
    let trimmed = url.trim();
    let parsed_url = url::Url::parse(trimmed).context("invalid playlist URL")?;
    if !matches!(parsed_url.scheme(), "http" | "https") || !parsed_url.has_host() {
        bail!("only http:// and https:// playlist URLs are supported");
    }
    let bytes = crate::http::get_bytes_limited(trimmed, &[], MAX_PLAYLIST_BYTES)
        .with_context(|| format!("failed to fetch playlist {trimmed}"))?;
    let text = String::from_utf8_lossy(&bytes);
    let parsed = parse(
        &text,
        ParseConfig {
            is_remote: true,
            allow_multicast: true,
        },
    );
    let display_name = name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            parsed_url
                .path_segments()
                .and_then(|mut s| s.next_back())
                .filter(|s| !s.is_empty())
                .map(|s| {
                    s.trim_end_matches(".m3u8")
                        .trim_end_matches(".m3u")
                        .trim_end_matches(".txt")
                        .to_string()
                })
                .filter(|s| !s.is_empty())
                .or_else(|| parsed_url.host_str().map(str::to_string))
                .unwrap_or_else(|| "Remote Playlist".to_string())
        });
    persist_parsed(&display_name, trimmed, false, mode, parsed)
}

/// Refreshes an existing source from disk or network, recording any error in `sources.last_error`.
pub fn refresh_source(source: &iptv_store::SourceRecord) -> Result<LoadSummary> {
    let res = if source.is_local {
        import_local_file(Path::new(&source.location), Some(&source.name), source.mode)
    } else {
        import_remote_url(&source.location, Some(&source.name), source.mode)
    };
    if let Err(e) = &res {
        let _ = iptv_store::set_source_error(source.id, &e.to_string());
    }
    res
}

fn persist_parsed(
    name: &str,
    location: &str,
    is_local: bool,
    mode: SourceMode,
    parsed: ParsedPlaylist,
) -> Result<LoadSummary> {
    let source_id = iptv_store::upsert_source(name, location, is_local, mode, 0)?;
    let parsed_entries = parsed.entries.len();
    let skipped_entries = parsed.skipped_entries;
    let epg_url = parsed.epg_urls.first().map(String::as_str);
    let total_channels = iptv_store::save_source_entries(source_id, &parsed.entries, epg_url)?;
    if epg_url.is_some() {
        let _ = crate::iptv::epg::sync_epg_urls_from_playlists();
    }
    Ok(LoadSummary {
        source_id,
        source_name: name.to_string(),
        parsed_entries,
        skipped_entries,
        total_channels,
    })
}

