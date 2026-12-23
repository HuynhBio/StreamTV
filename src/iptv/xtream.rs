//! Xtream Codes API importer: authenticates with `server_url + username + password`,
//! imports Live TV (and optional VOD) streams into SQLite, and registers XMLTV EPG automatically.
use crate::iptv::epg;
use crate::iptv::m3u::{ParsedEntry, StreamKind, StreamOptions};
use crate::iptv::merge::SourceMode;
use crate::iptv::store as iptv_store;
use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::collections::HashMap;

const MAX_API_BYTES: u64 = 32 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct XtreamSummary {
    pub source_name: String,
    pub live_count: usize,
    pub vod_count: usize,
    pub filtered_out: usize,
    pub total_channels: usize,
    pub epg_registered: bool,
}

#[derive(Deserialize)]
struct AuthResponse {
    user_info: Option<UserInfo>,
}

#[derive(Deserialize)]
struct UserInfo {
    auth: Option<serde_json::Value>,
    status: Option<String>,
}

#[derive(Deserialize)]
struct CategoryItem {
    category_id: serde_json::Value,
    category_name: String,
}

#[derive(Deserialize)]
struct LiveStreamItem {
    #[serde(default)]
    num: Option<serde_json::Value>,
    #[serde(default)]
    name: String,
    stream_id: serde_json::Value,
    #[serde(default)]
    stream_icon: Option<String>,
    #[serde(default)]
    epg_channel_id: Option<String>,
    #[serde(default)]
    category_id: Option<serde_json::Value>,
    #[serde(default)]
    tv_archive: Option<serde_json::Value>,
    #[serde(default)]
    tv_archive_duration: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct VodStreamItem {
    #[serde(default)]
    name: String,
    stream_id: serde_json::Value,
    #[serde(default)]
    stream_icon: Option<String>,
    #[serde(default)]
    category_id: Option<serde_json::Value>,
    #[serde(default)]
    container_extension: Option<String>,
}

fn val_to_string(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::String(s) => s.trim().to_string(),
        serde_json::Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

fn is_valid_stream_id(sid: &str) -> bool {
    !sid.is_empty() && sid.len() <= 20 && sid.bytes().all(|b| b.is_ascii_digit())
}

fn sanitize_container_ext(raw: Option<&str>) -> &str {
    raw.map(str::trim)
        .filter(|s| {
            !s.is_empty() && s.len() <= 8 && s.bytes().all(|b| b.is_ascii_alphanumeric())
        })
        .unwrap_or("mp4")
}

fn sanitize_icon_url(raw: Option<&str>) -> Option<String> {
    let s = raw?.trim();
    if s.is_empty() || crate::iptv::m3u::contains_control_chars(s) {
        return None;
    }
    url::Url::parse(s)
        .ok()
        .filter(|u| matches!(u.scheme(), "http" | "https") && u.has_host())
        .map(|_| s.to_string())
}
fn val_to_u32(v: Option<&serde_json::Value>) -> Option<u32> {
    let v = v?;
    match v {
        serde_json::Value::Number(n) => n.as_u64().map(|x| x as u32),
        serde_json::Value::String(s) => s.trim().parse::<u32>().ok(),
        _ => None,
    }
}

/// Normalizes an Xtream server URL (trims trailing `/` and validates `http`/`https`).
pub fn normalize_server(raw: &str) -> Result<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        bail!("server URL is empty");
    }
    let u = url::Url::parse(trimmed).context("invalid Xtream server URL")?;
    if !matches!(u.scheme(), "http" | "https") || !u.has_host() {
        bail!("Xtream server URL must use http:// or https://");
    }
    Ok(trimmed.to_string())
}

/// Builds the Xtream XMLTV EPG URL for an account.
pub fn build_xmltv_url(server: &str, username: &str, password: &str) -> String {
    let base = server.trim().trim_end_matches('/');
    let u = url::form_urlencoded::byte_serialize(username.as_bytes()).collect::<String>();
    let p = url::form_urlencoded::byte_serialize(password.as_bytes()).collect::<String>();
    format!("{base}/xmltv.php?username={u}&password={p}")
}

/// Builds the Xtream M3U8 URL (stored as source location so Refresh continues working seamlessly).
pub fn build_m3u_url(server: &str, username: &str, password: &str) -> String {
    let base = server.trim().trim_end_matches('/');
    let u = url::form_urlencoded::byte_serialize(username.as_bytes()).collect::<String>();
    let p = url::form_urlencoded::byte_serialize(password.as_bytes()).collect::<String>();
    format!("{base}/get.php?username={u}&password={p}&type=m3u_plus&output=ts")
}

/// Converts Xtream JSON Live + VOD payloads into `ParsedEntry` items.
pub fn map_xtream_entries(
    server: &str,
    username: &str,
    password: &str,
    live_cats_json: &str,
    live_streams_json: &str,
    vod_cats_json: Option<&str>,
    vod_streams_json: Option<&str>,
) -> (Vec<ParsedEntry>, usize, usize) {
    let base = server.trim().trim_end_matches('/');
    let u = url::form_urlencoded::byte_serialize(username.as_bytes()).collect::<String>();
    let p = url::form_urlencoded::byte_serialize(password.as_bytes()).collect::<String>();

    let parse_cats = |raw: &str| -> HashMap<String, String> {
        serde_json::from_str::<Vec<CategoryItem>>(raw)
            .unwrap_or_default()
            .into_iter()
            .map(|c| (val_to_string(&c.category_id), c.category_name))
            .collect()
    };

    let live_cats = parse_cats(live_cats_json);
    let live_items: Vec<LiveStreamItem> =
        serde_json::from_str(live_streams_json).unwrap_or_default();

    let mut entries = Vec::with_capacity(live_items.len());
    let mut live_count = 0usize;
    for item in live_items {
        let sid = val_to_string(&item.stream_id);
        if !is_valid_stream_id(&sid) || item.name.trim().is_empty() {
            continue;
        }
        let group = item
            .category_id
            .as_ref()
            .map(val_to_string)
            .and_then(|cid| live_cats.get(&cid).cloned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Live TV".into());
        let logo = sanitize_icon_url(item.stream_icon.as_deref());
        let tvg_id = item
            .epg_channel_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let has_archive = val_to_u32(item.tv_archive.as_ref()).unwrap_or(0) > 0;
        let archive_days = val_to_u32(item.tv_archive_duration.as_ref()).filter(|&d| d > 0);
        let url = format!("{base}/live/{u}/{p}/{sid}.m3u8");

        entries.push(ParsedEntry {
            name: item.name.trim().to_string(),
            url,
            kind: StreamKind::Http,
            group,
            logo,
            tvg_id,
            tvg_name: None,
            channel_number: val_to_u32(item.num.as_ref()).filter(|&n| n > 0),
            catchup: has_archive.then(|| "default".into()),
            catchup_days: archive_days,
            catchup_source: has_archive.then(|| {
                format!("{base}/timeshift/{u}/{p}/${{duration}}/${{(b)Y}}-${{(b)m}}-${{(b)d}}:${{(b)H}}-${{(b)M}}/{sid}.ts")
            }),
            video_title: None,
            video_desc: None,
            options: StreamOptions::default(),
        });
        live_count += 1;
    }

    let mut vod_count = 0usize;
    if let (Some(vc_raw), Some(vs_raw)) = (vod_cats_json, vod_streams_json) {
        let vod_cats = parse_cats(vc_raw);
        let vod_items: Vec<VodStreamItem> = serde_json::from_str(vs_raw).unwrap_or_default();
        for item in vod_items {
            let sid = val_to_string(&item.stream_id);
            if !is_valid_stream_id(&sid) || item.name.trim().is_empty() {
                continue;
            }
            let ext = sanitize_container_ext(item.container_extension.as_deref());
            let group = item
                .category_id
                .as_ref()
                .map(val_to_string)
                .and_then(|cid| vod_cats.get(&cid).cloned())
                .filter(|s| !s.is_empty())
                .map(|g| format!("VOD · {g}"))
                .unwrap_or_else(|| "VOD".into());
            let logo = sanitize_icon_url(item.stream_icon.as_deref());
            let url = format!("{base}/movie/{u}/{p}/{sid}.{ext}");
            entries.push(ParsedEntry {
                name: item.name.trim().to_string(),
                url,
                kind: StreamKind::Http,
                group,
                logo,
                tvg_id: None,
                tvg_name: None,
                channel_number: None,
                catchup: None,
                catchup_days: None,
                catchup_source: None,
                video_title: Some(item.name.trim().to_string()),
                video_desc: None,
                options: StreamOptions::default(),
            });
            vod_count += 1;
        }
    }

    (entries, live_count, vod_count)
}

/// Connects to an Xtream Codes server, validates credentials, imports Live TV + optional VOD,
/// and registers the XMLTV EPG source. Blocking — run on background thread.
#[allow(dead_code)]
pub fn import_xtream_account(
    server_url: &str,
    username: &str,
    password: &str,
    display_name: Option<&str>,
    include_vod: bool,
    mode: SourceMode,
) -> Result<XtreamSummary> {
    import_xtream_account_filtered(
        server_url,
        username,
        password,
        display_name,
        include_vod,
        mode,
        super::health::ImportQualityFilter::All,
        None,
    )
}

/// Same as `import_xtream_account`, optionally pre-probing streams to keep only channels matching `quality`.
#[allow(clippy::too_many_arguments)]
pub fn import_xtream_account_filtered(
    server_url: &str,
    username: &str,
    password: &str,
    display_name: Option<&str>,
    include_vod: bool,
    mode: SourceMode,
    quality: super::health::ImportQualityFilter,
    progress: Option<super::health::HealthScanHandle>,
) -> Result<XtreamSummary> {
    let base = normalize_server(server_url)?;
    let user = username.trim();
    let pass = password.trim();
    if user.is_empty() || pass.is_empty() {
        bail!("username and password are required");
    }

    let u_enc = url::form_urlencoded::byte_serialize(user.as_bytes()).collect::<String>();
    let p_enc = url::form_urlencoded::byte_serialize(pass.as_bytes()).collect::<String>();
    let api_base = format!("{base}/player_api.php?username={u_enc}&password={p_enc}");

    // 1. Validate credentials
    let auth_bytes = crate::http::get_bytes_limited(&api_base, &[], 2 * 1024 * 1024)
        .context("failed to connect to Xtream server")?;
    let auth: AuthResponse =
        serde_json::from_slice(&auth_bytes).context("invalid Xtream authentication response")?;
    let authed = auth
        .user_info
        .as_ref()
        .and_then(|u| u.auth.as_ref())
        .map(val_to_string)
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    if !authed {
        let status = auth
            .user_info
            .and_then(|u| u.status)
            .unwrap_or_else(|| "unauthorized".into());
        bail!("Xtream login failed ({status})");
    }

    // 2. Fetch Live categories & streams
    let fetch_str = |action: &str| -> Result<String> {
        let url = format!("{api_base}&action={action}");
        let bytes = crate::http::get_bytes_limited(&url, &[], MAX_API_BYTES)?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    };
    let live_cats = fetch_str("get_live_categories").unwrap_or_else(|_| "[]".into());
    let live_streams = fetch_str("get_live_streams").context("failed to fetch live streams")?;

    let (vod_cats, vod_streams) = if include_vod {
        (
            Some(fetch_str("get_vod_categories").unwrap_or_else(|_| "[]".into())),
            Some(fetch_str("get_vod_streams").unwrap_or_else(|_| "[]".into())),
        )
    } else {
        (None, None)
    };

    let (mut entries, live_count, vod_count) = map_xtream_entries(
        &base,
        user,
        pass,
        &live_cats,
        &live_streams,
        vod_cats.as_deref(),
        vod_streams.as_deref(),
    );
    if entries.is_empty() {
        bail!("no channels returned by Xtream server");
    }

    let (filtered_out, probed_health) = if quality != super::health::ImportQualityFilter::All {
        let (kept, dropped, probed) =
            super::health::filter_entries_by_quality(entries, quality, progress.clone());
        if progress
            .as_ref()
            .is_some_and(super::health::HealthScanHandle::is_cancelled)
        {
            bail!("{}", crate::i18n::t("Import cancelled"));
        }
        if kept.is_empty() {
            bail!(
                "{}",
                crate::i18n::t("No channels matched the allowed quality filter")
            );
        }
        entries = kept;
        (dropped, probed)
    } else {
        (0, Vec::new())
    };

    let name = display_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            url::Url::parse(&base)
                .ok()
                .and_then(|u| u.host_str().map(|h| format!("Xtream ({h})")))
                .unwrap_or_else(|| "Xtream Codes".into())
        });

    let location = build_m3u_url(&base, user, pass);
    let epg_url = build_xmltv_url(&base, user, pass);

    let source_id = iptv_store::upsert_source(&name, &location, false, mode, 0)?;
    let total_channels =
        iptv_store::save_source_entries(source_id, &entries, Some(&epg_url))?;
    if !probed_health.is_empty() {
        let _ = iptv_store::sync_probed_import_health(&probed_health);
    }
    let epg_registered =
        epg::import_epg_source(&epg_url, Some(&format!("{name} EPG")), false, 0).is_ok();

    Ok(XtreamSummary {
        source_name: name,
        live_count,
        vod_count,
        filtered_out,
        total_channels,
        epg_registered,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_xtream_live_vod_and_catchup_into_parsed_entries() {
        let live_cats = r#"[{"category_id":"10","category_name":"Vietnam"}]"#;
        let live_streams = r#"[
            {
                "num": 1,
                "name": "VTV1 HD",
                "stream_id": 1001,
                "stream_icon": "https://img.ex/vtv1.png",
                "epg_channel_id": "vtv1.vn",
                "category_id": "10",
                "tv_archive": 1,
                "tv_archive_duration": 3
            }
        ]"#;
        let vod_cats = r#"[{"category_id":"20","category_name":"Action"}]"#;
        let vod_streams = r#"[
            {
                "name": "Sample Movie",
                "stream_id": 5005,
                "category_id": "20",
                "container_extension": "mkv"
            }
        ]"#;

        let (entries, live, vod) = map_xtream_entries(
            "http://iptv.example:8080/",
            "alice",
            "secret",
            live_cats,
            live_streams,
            Some(vod_cats),
            Some(vod_streams),
        );
        assert_eq!(live, 1);
        assert_eq!(vod, 1);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].group, "Vietnam");
        assert_eq!(entries[0].url, "http://iptv.example:8080/live/alice/secret/1001.m3u8");
        assert_eq!(entries[0].catchup.as_deref(), Some("default"));
        assert_eq!(entries[0].catchup_days, Some(3));
        assert!(entries[0].catchup_source.as_deref().unwrap().contains("/timeshift/alice/secret/"));
        assert_eq!(entries[1].group, "VOD · Action");
        assert_eq!(entries[1].url, "http://iptv.example:8080/movie/alice/secret/5005.mkv");
    }

    #[test]
    fn rejects_malicious_xtream_stream_ids_extensions_and_icons() {
        let live_streams = r#"[
            {"name":"Inject","stream_id":"../admin?x=1","stream_icon":"file:///etc/passwd"},
            {"name":"Valid","stream_id":"42","stream_icon":"javascript:alert(1)"}
        ]"#;
        let vod_streams = r#"[
            {"name":"Movie","stream_id":"77","container_extension":"mp4?evil=1"}
        ]"#;
        let (entries, live, vod) = map_xtream_entries(
            "http://iptv.example:8080",
            "u",
            "p",
            "[]",
            live_streams,
            Some("[]"),
            Some(vod_streams),
        );
        assert_eq!(live, 1);
        assert_eq!(vod, 1);
        assert_eq!(entries[0].name, "Valid");
        assert_eq!(entries[0].logo, None);
        assert!(entries[1].url.ends_with("/77.mp4"));
    }
}
