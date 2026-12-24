//! IPTV-Org public directory client (`https://iptv-org.github.io/api/`):
//! fetches and caches `channels.json`, `streams.json`, `logos.json`, `countries.json`, and
//! `categories.json`, supports instant local search/filtering, live preview, and 1-click adding
//! into StreamTV's managed local playlist storage.
use crate::iptv::backup::{sanitize_m3u_attr, sanitize_m3u_line};
use crate::iptv::loader;
use crate::iptv::m3u;
use crate::iptv::merge::{SourceMode, fold_vietnamese};
use crate::store;
use anyhow::{Context, Result, bail};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::OnceLock;

pub const CHANNELS_URL: &str = "https://iptv-org.github.io/api/channels.json";
pub const STREAMS_URL: &str = "https://iptv-org.github.io/api/streams.json";
pub const LOGOS_URL: &str = "https://iptv-org.github.io/api/logos.json";
pub const COUNTRIES_URL: &str = "https://iptv-org.github.io/api/countries.json";
pub const CATEGORIES_URL: &str = "https://iptv-org.github.io/api/categories.json";

const MAX_API_BYTES: u64 = 32 * 1024 * 1024;
const CUSTOM_PLAYLIST_NAME: &str = "IPTV-Org";
const CUSTOM_PLAYLIST_FILE: &str = "iptv_org_saved.m3u8";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct IptvOrgStream {
    pub url: String,
    pub referrer: Option<String>,
    pub user_agent: Option<String>,
    pub quality: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct IptvOrgChannel {
    pub id: String,
    pub name: String,
    pub search_name: String,
    pub country: String,
    pub categories: Vec<String>,
    pub logo: Option<String>,
    pub is_nsfw: bool,
    pub streams: Vec<IptvOrgStream>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct IptvOrgCountry {
    pub code: String,
    pub name: String,
    pub channel_count: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct IptvOrgCategory {
    pub id: String,
    pub name: String,
    pub channel_count: usize,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct IptvOrgCatalog {
    pub fetched_at: i64,
    pub channels: Vec<IptvOrgChannel>,
    pub countries: Vec<IptvOrgCountry>,
    pub categories: Vec<IptvOrgCategory>,
}

// ───────────────────────── Raw upstream API DTOs ─────────────────────────

#[derive(Deserialize)]
struct RawChannel {
    id: String,
    name: String,
    #[serde(default)]
    alt_names: Vec<String>,
    #[serde(default)]
    country: String,
    #[serde(default)]
    categories: Vec<String>,
    #[serde(default)]
    is_nsfw: bool,
    #[serde(default)]
    closed: Option<String>,
}

#[derive(Deserialize)]
struct RawStream {
    #[serde(default)]
    channel: Option<String>,
    #[serde(default)]
    url: String,
    #[serde(default)]
    referrer: Option<String>,
    #[serde(default)]
    http_referrer: Option<String>,
    #[serde(default)]
    user_agent: Option<String>,
    #[serde(default)]
    quality: Option<String>,
}

#[derive(Deserialize)]
struct RawLogo {
    channel: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    format: Option<String>,
}

#[derive(Deserialize)]
struct RawCountry {
    code: String,
    name: String,
}

#[derive(Deserialize)]
struct RawCategory {
    id: String,
    name: String,
}

// ───────────────────────── Cache & Playlist Paths ─────────────────────────

pub fn cache_path() -> PathBuf {
    let dir = store::sources_store_dir().join("iptv-org");
    let _ = std::fs::create_dir_all(&dir);
    dir.join("catalog.json")
}

pub fn saved_playlist_path() -> PathBuf {
    store::playlists_store_dir().join(CUSTOM_PLAYLIST_FILE)
}

fn sanitize_slug(raw: &str) -> String {
    raw.trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        .collect::<String>()
        .to_ascii_lowercase()
}

pub fn country_m3u_url(country_code: &str) -> String {
    format!(
        "https://iptv-org.github.io/iptv/countries/{}.m3u",
        sanitize_slug(country_code)
    )
}

pub fn category_m3u_url(category_id: &str) -> String {
    format!(
        "https://iptv-org.github.io/iptv/categories/{}.m3u",
        sanitize_slug(category_id)
    )
}

/// Loads the locally cached IPTV-Org catalog from disk if available.
pub fn load_cached_catalog() -> Option<IptvOrgCatalog> {
    let bytes = std::fs::read(cache_path()).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn save_cached_catalog(catalog: &IptvOrgCatalog) -> Result<()> {
    let path = cache_path();
    let data = serde_json::to_vec(catalog)?;
    store::atomic_write_file(&path, &data)?;
    Ok(())
}

/// Joins the raw JSON payloads from the 5 `iptv-org` endpoints into a searchable catalog.
pub fn build_catalog_from_json(
    channels_json: &[u8],
    streams_json: &[u8],
    logos_json: &[u8],
    countries_json: &[u8],
    categories_json: &[u8],
    fetched_at: i64,
) -> Result<IptvOrgCatalog> {
    let raw_channels: Vec<RawChannel> =
        serde_json::from_slice(channels_json).context("invalid iptv-org channels.json")?;
    let raw_streams: Vec<RawStream> =
        serde_json::from_slice(streams_json).context("invalid iptv-org streams.json")?;
    let raw_logos: Vec<RawLogo> = serde_json::from_slice(logos_json).unwrap_or_default();
    let raw_countries: Vec<RawCountry> = serde_json::from_slice(countries_json).unwrap_or_default();
    let raw_categories: Vec<RawCategory> =
        serde_json::from_slice(categories_json).unwrap_or_default();

    // Group playable HTTP(S) streams by channel id (deduplicating URLs per channel)
    let mut streams_by_ch: HashMap<String, Vec<IptvOrgStream>> = HashMap::new();
    let mut seen_urls: HashMap<String, HashSet<String>> = HashMap::new();
    for s in raw_streams {
        let Some(ch_id) = s.channel.as_deref().map(str::trim).filter(|id| !id.is_empty()) else {
            continue;
        };
        let url = s.url.trim();
        let valid_http = !m3u::contains_control_chars(url)
            && url::Url::parse(url)
                .ok()
                .is_some_and(|u| matches!(u.scheme(), "http" | "https") && u.has_host());
        if !valid_http {
            continue;
        }
        let seen = seen_urls.entry(ch_id.to_string()).or_default();
        if !seen.insert(url.to_string()) {
            continue;
        }
        let referrer = s
            .referrer
            .or(s.http_referrer)
            .as_deref()
            .and_then(m3u::sanitize_header_value);
        let user_agent = s
            .user_agent
            .as_deref()
            .and_then(m3u::sanitize_header_value);
        let quality = s
            .quality
            .map(|v| sanitize_m3u_line(v.trim()))
            .filter(|v| !v.is_empty());
        streams_by_ch
            .entry(ch_id.to_string())
            .or_default()
            .push(IptvOrgStream {
                url: url.to_string(),
                referrer,
                user_agent,
                quality,
            });
    }

    // Pick best logo per channel (prefer PNG/JPEG/WEBP over SVG/unknown for crisp img() decoding)
    let mut logos_by_ch: HashMap<String, (u8, String)> = HashMap::new();
    for l in raw_logos {
        let u = l.url.trim();
        let valid_http = !m3u::contains_control_chars(u)
            && url::Url::parse(u)
                .ok()
                .is_some_and(|parsed| matches!(parsed.scheme(), "http" | "https") && parsed.has_host());
        if !valid_http {
            continue;
        }
        let rank: u8 = match l
            .format
            .as_deref()
            .unwrap_or_default()
            .to_ascii_uppercase()
            .as_str()
        {
            "PNG" => 3,
            "WEBP" | "JPEG" | "JPG" => 2,
            "SVG" => 1,
            _ => 1,
        };
        let replace = logos_by_ch
            .get(&l.channel)
            .is_none_or(|(prev_rank, _)| rank > *prev_rank);
        if replace {
            logos_by_ch.insert(l.channel, (rank, u.to_string()));
        }
    }

    let country_names: HashMap<String, String> = raw_countries
        .into_iter()
        .map(|c| (c.code.to_ascii_uppercase(), c.name))
        .collect();
    let category_names: HashMap<String, String> = raw_categories
        .into_iter()
        .map(|c| (c.id.to_ascii_lowercase(), c.name))
        .collect();

    let mut channels: Vec<IptvOrgChannel> = Vec::new();
    let mut country_counts: HashMap<String, usize> = HashMap::new();
    let mut category_counts: HashMap<String, usize> = HashMap::new();

    for ch in raw_channels {
        if ch.closed.as_deref().is_some_and(|c| !c.trim().is_empty()) {
            continue;
        }
        let Some(streams) = streams_by_ch.remove(&ch.id) else {
            continue;
        };
        if streams.is_empty() {
            continue;
        }
        let country = ch.country.trim().to_ascii_uppercase();
        let categories: Vec<String> = ch
            .categories
            .into_iter()
            .map(|c| c.trim().to_ascii_lowercase())
            .filter(|c| !c.is_empty())
            .collect();

        if !ch.is_nsfw {
            if !country.is_empty() {
                *country_counts.entry(country.clone()).or_insert(0) += 1;
            }
            for cat in &categories {
                *category_counts.entry(cat.clone()).or_insert(0) += 1;
            }
        }

        let mut search_parts = vec![ch.name.clone(), ch.id.clone(), country.clone()];
        if let Some(cn) = country_names.get(&country) {
            search_parts.push(cn.clone());
        }
        search_parts.extend(ch.alt_names);
        let search_name = fold_vietnamese(&search_parts.join(" "));

        let logo = logos_by_ch.get(&ch.id).map(|(_, u)| u.clone());

        channels.push(IptvOrgChannel {
            id: ch.id,
            name: ch.name,
            search_name,
            country,
            categories,
            logo,
            is_nsfw: ch.is_nsfw,
            streams,
        });
    }

    // Sort: Vietnam channels first, then alphabetical
    channels.sort_by(|a, b| {
        let a_vn = a.country == "VN";
        let b_vn = b.country == "VN";
        b_vn.cmp(&a_vn)
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
    });

    let mut countries: Vec<IptvOrgCountry> = country_counts
        .into_iter()
        .map(|(code, channel_count)| {
            let name = country_names
                .get(&code)
                .cloned()
                .unwrap_or_else(|| code.clone());
            IptvOrgCountry {
                code,
                name,
                channel_count,
            }
        })
        .collect();
    countries.sort_by(|a, b| {
        let a_vn = a.code == "VN";
        let b_vn = b.code == "VN";
        b_vn.cmp(&a_vn)
            .then_with(|| b.channel_count.cmp(&a.channel_count))
            .then_with(|| a.name.cmp(&b.name))
    });

    let mut categories: Vec<IptvOrgCategory> = category_counts
        .into_iter()
        .map(|(id, channel_count)| {
            let name = category_names.get(&id).cloned().unwrap_or_else(|| id.clone());
            IptvOrgCategory {
                id,
                name,
                channel_count,
            }
        })
        .collect();
    categories.sort_by(|a, b| {
        b.channel_count
            .cmp(&a.channel_count)
            .then_with(|| a.name.cmp(&b.name))
    });

    Ok(IptvOrgCatalog {
        fetched_at,
        channels,
        countries,
        categories,
    })
}

/// Fetches the latest `iptv-org` JSON API files in parallel and writes the local disk cache.
/// Blocking — call on a background thread.
pub fn fetch_and_cache_catalog() -> Result<IptvOrgCatalog> {
    let fetch = |url: &str| -> Result<Vec<u8>> {
        crate::http::get_bytes_limited(url, &[], MAX_API_BYTES)
            .with_context(|| format!("failed to fetch {url}"))
    };

    let (ch_res, st_res, lg_res, co_res, ca_res) = std::thread::scope(|scope| {
        let h_ch = scope.spawn(|| fetch(CHANNELS_URL));
        let h_st = scope.spawn(|| fetch(STREAMS_URL));
        let h_lg = scope.spawn(|| fetch(LOGOS_URL));
        let h_co = scope.spawn(|| fetch(COUNTRIES_URL));
        let h_ca = scope.spawn(|| fetch(CATEGORIES_URL));
        (
            h_ch.join().unwrap_or_else(|_| Err(anyhow::anyhow!("channels thread panicked"))),
            h_st.join().unwrap_or_else(|_| Err(anyhow::anyhow!("streams thread panicked"))),
            h_lg.join().unwrap_or_else(|_| Err(anyhow::anyhow!("logos thread panicked"))),
            h_co.join().unwrap_or_else(|_| Err(anyhow::anyhow!("countries thread panicked"))),
            h_ca.join().unwrap_or_else(|_| Err(anyhow::anyhow!("categories thread panicked"))),
        )
    });

    let channels_bytes = ch_res?;
    let streams_bytes = st_res?;
    let logos_bytes = lg_res.unwrap_or_else(|_| b"[]".to_vec());
    let countries_bytes = co_res.unwrap_or_else(|_| b"[]".to_vec());
    let categories_bytes = ca_res.unwrap_or_else(|_| b"[]".to_vec());

    let catalog = build_catalog_from_json(
        &channels_bytes,
        &streams_bytes,
        &logos_bytes,
        &countries_bytes,
        &categories_bytes,
        chrono::Utc::now().timestamp(),
    )?;
    if catalog.channels.is_empty() {
        bail!("iptv-org returned 0 playable channels");
    }
    let _ = save_cached_catalog(&catalog);
    Ok(catalog)
}

/// Filters `catalog.channels` by search text (accent-insensitive), country code, category id, and NSFW flag.
pub fn filter_channels<'a>(
    catalog: &'a IptvOrgCatalog,
    query: &str,
    country: Option<&str>,
    category: Option<&str>,
    include_nsfw: bool,
) -> Vec<&'a IptvOrgChannel> {
    let tokens: Vec<String> = fold_vietnamese(query)
        .split_whitespace()
        .map(str::to_string)
        .collect();
    let country_upper = country.map(|c| c.trim().to_ascii_uppercase());
    let cat_lower = category.map(|c| c.trim().to_ascii_lowercase());

    catalog
        .channels
        .iter()
        .filter(|ch| {
            if !include_nsfw && ch.is_nsfw {
                return false;
            }
            if let Some(cc) = country_upper.as_deref()
                && ch.country != cc
            {
                return false;
            }
            if let Some(cat) = cat_lower.as_deref()
                && !ch.categories.iter().any(|c| c == cat)
            {
                return false;
            }
            tokens.is_empty() || tokens.iter().all(|tok| ch.search_name.contains(tok))
        })
        .collect()
}

/// Returns the set of `iptv-org` channel IDs already saved in StreamTV's managed `IPTV-Org` playlist.
pub fn saved_channel_ids() -> HashSet<String> {
    let Ok(raw) = std::fs::read_to_string(saved_playlist_path()) else {
        return HashSet::new();
    };
    let parsed = crate::iptv::m3u::parse(
        &raw,
        crate::iptv::m3u::ParseConfig {
            is_remote: false,
            allow_multicast: false,
        },
    );
    parsed
        .entries
        .into_iter()
        .filter_map(|e| e.tvg_id)
        .collect()
}

fn playlist_lock() -> &'static Mutex<()> {
    static PLAYLIST_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    PLAYLIST_LOCK.get_or_init(|| Mutex::new(()))
}

/// Appends `ch` (all of its streams + metadata/headers) to StreamTV's managed `IPTV-Org` playlist
/// and refreshes SQLite. Returns `Ok(true)` if newly added, `Ok(false)` if already present.
pub fn add_channel_to_library(ch: &IptvOrgChannel, mode: SourceMode) -> Result<bool> {
    if ch.streams.is_empty() {
        bail!("channel has no playable streams");
    }
    let _guard = playlist_lock().lock();

    let path = saved_playlist_path();
    let existing = std::fs::read_to_string(&path).unwrap_or_else(|_| "#EXTM3U\n".to_string());

    // Skip if all stream URLs of this channel are already in the managed file
    let existing_urls: HashSet<&str> = existing
        .lines()
        .map(str::trim)
        .filter(|l| {
            l.get(..7).is_some_and(|p| p.eq_ignore_ascii_case("http://"))
                || l.get(..8).is_some_and(|p| p.eq_ignore_ascii_case("https://"))
        })
        .collect();
    let new_streams: Vec<&IptvOrgStream> = ch
        .streams
        .iter()
        .filter(|s| !existing_urls.contains(s.url.as_str()))
        .collect();
    if new_streams.is_empty() {
        return Ok(false);
    }

    let mut content = if existing.trim_start().starts_with("#EXTM3U") {
        existing
    } else {
        format!("#EXTM3U\n{existing}")
    };
    if !content.ends_with('\n') {
        content.push('\n');
    }

    let group = ch
        .categories
        .first()
        .map(|cat| {
            let mut chars = cat.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                None => "IPTV-Org".into(),
            }
        })
        .unwrap_or_else(|| {
            if ch.country.is_empty() {
                "IPTV-Org".into()
            } else {
                ch.country.clone()
            }
        });

    for st in new_streams {
        let clean_url = sanitize_m3u_line(st.url.trim());
        if clean_url.is_empty() {
            continue;
        }
        let mut extinf = format!("#EXTINF:-1 tvg-id=\"{}\"", sanitize_m3u_attr(&ch.id));
        if let Some(logo) = &ch.logo {
            extinf.push_str(&format!(" tvg-logo=\"{}\"", sanitize_m3u_attr(logo)));
        }
        extinf.push_str(&format!(
            " group-title=\"{}\",{}",
            sanitize_m3u_attr(&group),
            sanitize_m3u_line(&ch.name)
        ));
        content.push_str(&extinf);
        content.push('\n');
        if let Some(ua) = st
            .user_agent
            .as_deref()
            .and_then(m3u::sanitize_header_value)
        {
            content.push_str(&format!("#EXTVLCOPT:http-user-agent={ua}\n"));
        }
        if let Some(rf) = st
            .referrer
            .as_deref()
            .and_then(m3u::sanitize_header_value)
        {
            content.push_str(&format!("#EXTVLCOPT:http-referrer={rf}\n"));
        }
        content.push_str(&clean_url);
        content.push('\n');
    }

    store::atomic_write_file(&path, content.as_bytes())?;

    loader::import_local_file(&path, Some(CUSTOM_PLAYLIST_NAME), mode)?;
    Ok(true)
}

/// Removes `ch` (by `tvg-id` or stream URLs) from StreamTV's managed `IPTV-Org` playlist
/// and refreshes SQLite. If the playlist becomes empty, removes the file and its SQLite source.
/// Returns `Ok(true)` if removed, `Ok(false)` if it was not present.
pub fn remove_channel_from_library(ch: &IptvOrgChannel, mode: SourceMode) -> Result<bool> {
    let _guard = playlist_lock().lock();
    let path = saved_playlist_path();
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return Ok(false);
    };

    let parsed = crate::iptv::m3u::parse(
        &raw,
        crate::iptv::m3u::ParseConfig {
            is_remote: false,
            allow_multicast: false,
        },
    );
    let target_urls: HashSet<&str> = ch.streams.iter().map(|s| s.url.trim()).collect();
    let original_len = parsed.entries.len();
    let remaining: Vec<_> = parsed
        .entries
        .into_iter()
        .filter(|e| {
            e.tvg_id.as_deref() != Some(ch.id.as_str())
                && !target_urls.contains(e.url.trim())
        })
        .collect();
    if remaining.len() == original_len {
        return Ok(false);
    }

    let path_str = path.to_string_lossy().into_owned();
    let existing_source = crate::iptv::store::list_sources()
        .into_iter()
        .find(|s| s.location == path_str || s.stored_path.as_deref() == Some(path_str.as_str()));

    if remaining.is_empty() {
        let _ = std::fs::remove_file(&path);
        if let Some(src) = existing_source {
            let _ = crate::iptv::store::delete_source(src.id);
        }
        return Ok(true);
    }

    let mut content = String::from("#EXTM3U\n");
    for entry in remaining {
        let clean_url = sanitize_m3u_line(entry.url.trim());
        if clean_url.is_empty() {
            continue;
        }
        let mut extinf = String::from("#EXTINF:-1");
        if let Some(tvg_id) = &entry.tvg_id {
            extinf.push_str(&format!(" tvg-id=\"{}\"", sanitize_m3u_attr(tvg_id)));
        }
        if let Some(logo) = &entry.logo {
            extinf.push_str(&format!(" tvg-logo=\"{}\"", sanitize_m3u_attr(logo)));
        }
        extinf.push_str(&format!(
            " group-title=\"{}\",{}",
            sanitize_m3u_attr(&entry.group),
            sanitize_m3u_line(&entry.name)
        ));
        content.push_str(&extinf);
        content.push('\n');
        if let Some(ua) = entry
            .options
            .headers
            .user_agent
            .as_deref()
            .and_then(m3u::sanitize_header_value)
        {
            content.push_str(&format!("#EXTVLCOPT:http-user-agent={ua}\n"));
        }
        if let Some(rf) = entry
            .options
            .headers
            .referrer
            .as_deref()
            .and_then(m3u::sanitize_header_value)
        {
            content.push_str(&format!("#EXTVLCOPT:http-referrer={rf}\n"));
        }
        content.push_str(&clean_url);
        content.push('\n');
    }

    store::atomic_write_file(&path, content.as_bytes())?;
    let effective_mode = existing_source.map(|s| s.mode).unwrap_or(mode);
    loader::import_local_file(&path, Some(CUSTOM_PLAYLIST_NAME), effective_mode)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_filters_and_adds_iptv_org_channels() {
        let ch_json = br#"[
            {"id":"VTV1.vn","name":"VTV1","alt_names":["Vietnam TV 1"],"country":"VN","categories":["news","general"],"is_nsfw":false},
            {"id":"CNN.us","name":"CNN International","country":"US","categories":["news"],"is_nsfw":false},
            {"id":"Adult.xx","name":"Adult Test","country":"US","categories":["xxx"],"is_nsfw":true},
            {"id":"NoStream.vn","name":"No Stream TV","country":"VN","categories":["general"],"is_nsfw":false}
        ]"#;
        let st_json = br#"[
            {"channel":"VTV1.vn","url":"https://live.example/vtv1.m3u8","http_referrer":"https://vtv.vn","user_agent":"Mozilla/5.0","quality":"1080p"},
            {"channel":"CNN.us","url":"https://live.example/cnn.m3u8","quality":"720p"},
            {"channel":"Adult.xx","url":"https://live.example/xxx.m3u8"}
        ]"#;
        let lg_json = br#"[
            {"channel":"VTV1.vn","url":"https://img.example/vtv1.svg","format":"SVG"},
            {"channel":"VTV1.vn","url":"https://img.example/vtv1.png","format":"PNG"}
        ]"#;
        let co_json = br#"[
            {"code":"VN","name":"Vietnam"},
            {"code":"US","name":"United States"}
        ]"#;
        let ca_json = br#"[
            {"id":"news","name":"News"},
            {"id":"general","name":"General"}
        ]"#;

        let cat = build_catalog_from_json(ch_json, st_json, lg_json, co_json, ca_json, 1700000000)
            .unwrap();
        // NoStream.vn excluded because it has no streams
        assert_eq!(cat.channels.len(), 3);
        // Vietnam sorted first, PNG logo preferred over SVG
        assert_eq!(cat.channels[0].id, "VTV1.vn");
        assert_eq!(
            cat.channels[0].logo.as_deref(),
            Some("https://img.example/vtv1.png")
        );
        assert_eq!(
            cat.channels[0].streams[0].referrer.as_deref(),
            Some("https://vtv.vn")
        );

        // NSFW filtered out by default
        let sfw = filter_channels(&cat, "", None, None, false);
        assert_eq!(sfw.len(), 2);

        // Filter by country + search by alt_name
        let vn_found = filter_channels(&cat, "vietnam tv", Some("VN"), Some("news"), false);
        assert_eq!(vn_found.len(), 1);
        assert_eq!(vn_found[0].id, "VTV1.vn");

        // Adding channel to managed playlist deduplicates on second call,
        // and removing removes only that channel (cleaning up when empty).
        let cnn = cat.channels.iter().find(|c| c.id == "CNN.us").unwrap();
        let _ = std::fs::remove_file(saved_playlist_path());
        assert!(add_channel_to_library(&cat.channels[0], SourceMode::Merge).unwrap());
        assert!(!add_channel_to_library(&cat.channels[0], SourceMode::Merge).unwrap());
        assert!(add_channel_to_library(cnn, SourceMode::Merge).unwrap());
        assert!(saved_channel_ids().contains("VTV1.vn"));
        assert!(saved_channel_ids().contains("CNN.us"));

        assert!(remove_channel_from_library(&cat.channels[0], SourceMode::Merge).unwrap());
        assert!(!remove_channel_from_library(&cat.channels[0], SourceMode::Merge).unwrap());
        assert!(!saved_channel_ids().contains("VTV1.vn"));
        assert!(saved_channel_ids().contains("CNN.us"));

        assert!(remove_channel_from_library(cnn, SourceMode::Merge).unwrap());
        assert!(saved_channel_ids().is_empty());
        let _ = std::fs::remove_file(saved_playlist_path());
    }
}

