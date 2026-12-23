//! Safe playlist loader for local `.m3u` / `.m3u8` / `.txt` files and remote HTTP(S) URLs.
//! All imported playlists are saved into StreamTV's managed `<data_dir>/sources/playlists/` folder
//! so the app never depends on keeping external imported files in place.
use super::health::{self, HealthScanHandle, ImportQualityFilter};
use super::m3u::{ParseConfig, ParsedPlaylist, parse};
use super::merge::SourceMode;
use super::store as iptv_store;
use crate::store;
use anyhow::{Context, Result, bail};
use std::io::Read;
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
    pub filtered_out: usize,
    pub total_channels: usize,
}

fn playlist_ext(path_or_url: &str) -> &'static str {
    let clean = path_or_url.split(&['?', '#'][..]).next().unwrap_or(path_or_url);
    let lower = clean.to_ascii_lowercase();
    if lower.ends_with(".m3u8") {
        "m3u8"
    } else if lower.ends_with(".txt") {
        "txt"
    } else {
        "m3u"
    }
}

/// Validates and imports a local `.m3u` / `.m3u8` / `.txt` playlist file into SQLite,
/// copying the file into StreamTV's dedicated managed storage directory so it no longer reads
/// directly from the original external path.
pub fn import_local_file(path: &Path, name: Option<&str>, mode: SourceMode) -> Result<LoadSummary> {
    import_local_file_filtered(path, name, mode, ImportQualityFilter::All, None)
}

fn read_bounded_file(path: &Path, max_bytes: u64) -> Result<Vec<u8>> {
    let file = std::fs::File::open(path)
        .with_context(|| format!("cannot read playlist file {}", path.display()))?;
    let meta = file
        .metadata()
        .with_context(|| format!("cannot stat playlist file {}", path.display()))?;
    if !meta.is_file() {
        bail!("not a regular file: {}", path.display());
    }
    let mut bytes = Vec::new();
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .with_context(|| format!("failed to read {}", path.display()))?;
    if bytes.len() as u64 > max_bytes {
        bail!(
            "playlist file exceeds maximum allowed size ({} MB)",
            max_bytes / (1024 * 1024)
        );
    }
    Ok(bytes)
}

/// Imports a local playlist file, optionally probing streams and keeping only entries that match `quality`.
pub fn import_local_file_filtered(
    path: &Path,
    name: Option<&str>,
    mode: SourceMode,
    quality: ImportQualityFilter,
    progress: Option<HealthScanHandle>,
) -> Result<LoadSummary> {
    let bytes = read_bounded_file(path, MAX_PLAYLIST_BYTES)?;
    let text = String::from_utf8_lossy(&bytes);
    let mut parsed = parse(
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

    let (filtered_out, probed_health) = apply_quality_filter(&mut parsed, quality, progress)?;

    // Save an independent managed copy inside `<data_dir>/sources/playlists/`
    let playlists_dir = store::playlists_store_dir();
    let already_managed = std::fs::canonicalize(path)
        .ok()
        .zip(std::fs::canonicalize(&playlists_dir).ok())
        .is_some_and(|(p, d)| p.starts_with(&d));
    let managed_path = if already_managed {
        path.to_path_buf()
    } else {
        let orig_key = path.to_string_lossy();
        let ext = playlist_ext(&orig_key);
        store::save_managed_file(&playlists_dir, &orig_key, &display_name, ext, &bytes)?
    };
    let managed_str = managed_path.to_string_lossy().into_owned();

    persist_parsed(
        &display_name,
        &managed_str,
        Some(&managed_str),
        true,
        mode,
        parsed,
        filtered_out,
        probed_health,
    )
}

/// Downloads and imports a remote HTTP(S) playlist URL with bounded size limit,
/// saving a local snapshot copy inside `<data_dir>/sources/playlists/`.
pub fn import_remote_url(url: &str, name: Option<&str>, mode: SourceMode) -> Result<LoadSummary> {
    import_remote_url_filtered(url, name, mode, ImportQualityFilter::All, None)
}

/// Downloads and imports a remote HTTP(S) playlist URL, optionally filtering channels by `quality`.
pub fn import_remote_url_filtered(
    url: &str,
    name: Option<&str>,
    mode: SourceMode,
    quality: ImportQualityFilter,
    progress: Option<HealthScanHandle>,
) -> Result<LoadSummary> {
    let trimmed = url.trim();
    let parsed_url = url::Url::parse(trimmed).context("invalid playlist URL")?;
    if !matches!(parsed_url.scheme(), "http" | "https") || !parsed_url.has_host() {
        bail!("only http:// and https:// playlist URLs are supported");
    }
    let bytes = crate::http::get_bytes_limited(trimmed, &[], MAX_PLAYLIST_BYTES)
        .with_context(|| format!("failed to fetch playlist {}", crate::http::redact_url(trimmed)))?;
    let text = String::from_utf8_lossy(&bytes);
    let mut parsed = parse(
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

    let (filtered_out, probed_health) = apply_quality_filter(&mut parsed, quality, progress)?;

    let stored = store::save_managed_file(
        &store::playlists_store_dir(),
        trimmed,
        &display_name,
        playlist_ext(trimmed),
        &bytes,
    )
    .ok()
    .map(|p| p.to_string_lossy().into_owned());

    persist_parsed(
        &display_name,
        trimmed,
        stored.as_deref(),
        false,
        mode,
        parsed,
        filtered_out,
        probed_health,
    )
}

type ProbedHealthList = Vec<(String, health::HealthStatus, u32)>;

fn apply_quality_filter(
    parsed: &mut ParsedPlaylist,
    quality: ImportQualityFilter,
    progress: Option<HealthScanHandle>,
) -> Result<(usize, ProbedHealthList)> {
    if quality == ImportQualityFilter::All || parsed.entries.is_empty() {
        return Ok((0, Vec::new()));
    }
    let orig_len = parsed.entries.len();
    let entries = std::mem::take(&mut parsed.entries);
    let (kept, filtered_out, probed) =
        health::filter_entries_by_quality(entries, quality, progress.clone());
    if progress.as_ref().is_some_and(HealthScanHandle::is_cancelled) {
        bail!("{}", crate::i18n::t("Import cancelled"));
    }
    if orig_len > 0 && kept.is_empty() {
        bail!(
            "{}",
            crate::i18n::t("No channels matched the allowed quality filter")
        );
    }
    parsed.entries = kept;
    Ok((filtered_out, probed))
}

/// Refreshes an existing source:
/// - Local sources read from their managed copy in `<data_dir>/sources/playlists/` (migrating legacy paths automatically).
/// - Remote sources download fresh data and update their managed local snapshot (falling back to the stored snapshot if offline).
pub fn refresh_source(source: &iptv_store::SourceRecord) -> Result<LoadSummary> {
    let res = if source.is_local {
        let local_path = source
            .stored_path
            .as_deref()
            .filter(|p| Path::new(p).is_file())
            .unwrap_or(&source.location);
        let p = Path::new(local_path);
        match read_bounded_file(p, MAX_PLAYLIST_BYTES) {
            Ok(bytes) => {
                let text = String::from_utf8_lossy(&bytes);
                let parsed = parse(
                    &text,
                    ParseConfig {
                        is_remote: false,
                        allow_multicast: true,
                    },
                );
                // Ensure a managed copy exists without creating a duplicate source row
                let playlists_dir = store::playlists_store_dir();
                let already_managed = std::fs::canonicalize(p)
                    .ok()
                    .zip(std::fs::canonicalize(&playlists_dir).ok())
                    .is_some_and(|(cp, cd)| cp.starts_with(&cd));
                let stored = if already_managed {
                    Some(local_path.to_string())
                } else {
                    store::save_managed_file(
                        &playlists_dir,
                        &source.location,
                        &source.name,
                        playlist_ext(local_path),
                        &bytes,
                    )
                    .ok()
                    .map(|mp| mp.to_string_lossy().into_owned())
                };
                persist_into_existing_source(
                    source.id,
                    &source.name,
                    stored.as_deref(),
                    parsed,
                    0,
                    Vec::new(),
                )
            }
            Err(e) => Err(e),
        }
    } else {
        match import_remote_url(&source.location, Some(&source.name), source.mode) {
            Ok(summary) => Ok(summary),
            Err(net_err) => {
                // Offline fallback: re-parse from our local managed snapshot when available
                if let Some(cached) = source
                    .stored_path
                    .as_deref()
                    .filter(|p| Path::new(p).is_file())
                    && let Ok(bytes) = read_bounded_file(Path::new(cached), MAX_PLAYLIST_BYTES)
                {
                    let text = String::from_utf8_lossy(&bytes);
                    let parsed = parse(
                        &text,
                        ParseConfig {
                            is_remote: true,
                            allow_multicast: true,
                        },
                    );
                    let _ = persist_into_existing_source(
                        source.id,
                        &source.name,
                        Some(cached),
                        parsed,
                        0,
                        Vec::new(),
                    );
                }
                Err(net_err)
            }
        }
    };
    if let Err(e) = &res {
        let _ = iptv_store::set_source_error(source.id, &crate::http::redact_url(&e.to_string()));
    }
    res
}

fn persist_into_existing_source(
    source_id: i64,
    name: &str,
    stored_path: Option<&str>,
    parsed: ParsedPlaylist,
    filtered_out: usize,
    probed_health: Vec<(String, health::HealthStatus, u32)>,
) -> Result<LoadSummary> {
    if let Some(sp) = stored_path {
        let _ = iptv_store::set_source_stored_path(source_id, sp);
    }
    let parsed_entries = parsed.entries.len();
    let skipped_entries = parsed.skipped_entries;
    let epg_url = parsed.epg_urls.first().map(String::as_str);
    let total_channels = iptv_store::save_source_entries(source_id, &parsed.entries, epg_url)?;
    if !probed_health.is_empty() {
        let _ = iptv_store::sync_probed_import_health(&probed_health);
    }
    if epg_url.is_some() {
        let _ = crate::iptv::epg::sync_epg_urls_from_playlists();
    }
    Ok(LoadSummary {
        source_id,
        source_name: name.to_string(),
        parsed_entries,
        skipped_entries,
        filtered_out,
        total_channels,
    })
}

#[allow(clippy::too_many_arguments)]
fn persist_parsed(
    name: &str,
    location: &str,
    stored_path: Option<&str>,
    is_local: bool,
    mode: SourceMode,
    parsed: ParsedPlaylist,
    filtered_out: usize,
    probed_health: Vec<(String, health::HealthStatus, u32)>,
) -> Result<LoadSummary> {
    let source_id = iptv_store::upsert_source(name, location, is_local, mode, 0)?;
    if let Some(sp) = stored_path {
        let _ = iptv_store::set_source_stored_path(source_id, sp);
    }
    let parsed_entries = parsed.entries.len();
    let skipped_entries = parsed.skipped_entries;
    let epg_url = parsed.epg_urls.first().map(String::as_str);
    let total_channels = iptv_store::save_source_entries(source_id, &parsed.entries, epg_url)?;
    if !probed_health.is_empty() {
        let _ = iptv_store::sync_probed_import_health(&probed_health);
    }
    if epg_url.is_some() {
        let _ = crate::iptv::epg::sync_epg_urls_from_playlists();
    }
    Ok(LoadSummary {
        source_id,
        source_name: name.to_string(),
        parsed_entries,
        skipped_entries,
        filtered_out,
        total_channels,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_local_playlist_to_managed_storage_so_deleting_original_still_refreshes() {
        let orig = std::env::temp_dir().join(format!(
            "streamtv-import-orig-{}.m3u",
            std::process::id()
        ));
        std::fs::write(
            &orig,
            "#EXTM3U\n#EXTINF:-1 group-title=\"Test\",VTV1 Managed\nhttps://example.com/vtv1.m3u8\n",
        )
        .unwrap();

        let sum = import_local_file(&orig, Some("ManagedTest"), SourceMode::Separate).unwrap();
        assert_eq!(sum.parsed_entries, 1);

        // Delete the original external file completely!
        std::fs::remove_file(&orig).unwrap();
        assert!(!orig.exists());

        // The source's location & stored_path must now point to StreamTV's managed directory
        let src = iptv_store::list_sources()
            .into_iter()
            .find(|s| s.id == sum.source_id)
            .expect("saved source");
        let stored = src.stored_path.as_deref().expect("stored_path set");
        assert!(Path::new(stored).is_file());
        assert!(Path::new(stored).starts_with(store::playlists_store_dir()));

        // Refreshing succeeds even though the original file is gone!
        let refreshed = refresh_source(&src).unwrap();
        assert_eq!(refreshed.parsed_entries, 1);

        // Deleting the source cleans up the managed file too
        let stored_path = std::path::PathBuf::from(stored);
        let _ = iptv_store::delete_source(src.id);
        assert!(!stored_path.exists());
    }
}
