//! `TVSources`-style mirror aggregation, channel key normalization, and Vietnamese diacritic folding.
use super::m3u::{DrmScheme, ParsedEntry, StreamKind, StreamOptions};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;

/// How a playlist source integrates into the channel catalog (Viet-SimpleTV `TVS` vs `STV`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceMode {
    /// Merge channels with matching normalized names/IDs into shared entries with failover streams.
    #[default]
    Merge,
    /// Keep all channels from this playlist separate in their own source scope (e.g. Viettel, FPT, Film).
    Separate,
}

impl SourceMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Merge => "merge",
            Self::Separate => "separate",
        }
    }

    pub fn from_str(s: &str) -> Self {
        match s {
            "separate" => Self::Separate,
            _ => Self::Merge,
        }
    }
}

/// Input batch representing one enabled playlist source in priority order.
pub struct SourceBatch<'a> {
    pub source_id: i64,
    pub source_name: &'a str,
    pub mode: SourceMode,
    pub entries: &'a [ParsedEntry],
}

/// A single failover stream belonging to an aggregated channel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AggregatedStream {
    pub source_id: i64,
    pub source_name: String,
    pub stream_key: String,
    pub url: String,
    pub kind: StreamKind,
    pub options: StreamOptions,
}

/// Aggregated channel ready to persist into SQLite (`channels` + `channel_streams`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AggregatedChannel {
    pub channel_key: String,
    pub number: u32,
    pub name: String,
    pub search_name: String,
    pub group_name: String,
    pub logo: Option<String>,
    pub tvg_id: Option<String>,
    pub tvg_name: Option<String>,
    pub catchup: Option<String>,
    pub catchup_days: Option<u32>,
    pub catchup_source: Option<String>,
    pub video_title: Option<String>,
    pub video_desc: Option<String>,
    pub is_drm: bool,
    pub drm_scheme: Option<DrmScheme>,
    pub is_acestream: bool,
    pub streams: Vec<AggregatedStream>,
}

/// Folds Vietnamese diacritics and lowercases ASCII/Latin text into a reusable `String` buffer
/// without per-call heap allocations.
pub fn fold_vietnamese_into(input: &str, out: &mut String) {
    out.clear();
    out.reserve(input.len());
    let mut prev_space = true;
    for ch in input.chars() {
        // Ignore NFD combining diacritical marks (e.g. decomposed Vietnamese tone/accent marks)
        // so `"Việt"` (NFC) and `"Vie\u{0302}\u{0323}t"` (NFD) both fold identically to `"viet"`.
        if ('\u{0300}'..='\u{036F}').contains(&ch) {
            continue;
        }
        let mapped = match ch {
            'à' | 'á' | 'ạ' | 'ả' | 'ã' | 'â' | 'ầ' | 'ấ' | 'ậ' | 'ẩ' | 'ẫ' | 'ă' | 'ằ' | 'ắ'
            | 'ặ' | 'ẳ' | 'ẵ' | 'À' | 'Á' | 'Ạ' | 'Ả' | 'Ã' | 'Â' | 'Ầ' | 'Ấ' | 'Ậ' | 'Ẩ'
            | 'Ẫ' | 'Ă' | 'Ằ' | 'Ắ' | 'Ặ' | 'Ẳ' | 'Ẵ' => 'a',
            'è' | 'é' | 'ẹ' | 'ẻ' | 'ẽ' | 'ê' | 'ề' | 'ế' | 'ệ' | 'ể' | 'ễ' | 'È' | 'É' | 'Ẹ'
            | 'Ẻ' | 'Ẽ' | 'Ê' | 'Ề' | 'Ế' | 'Ệ' | 'Ể' | 'Ễ' => 'e',
            'ì' | 'í' | 'ị' | 'ỉ' | 'ĩ' | 'Ì' | 'Í' | 'Ị' | 'Ỉ' | 'Ĩ' => 'i',
            'ò' | 'ó' | 'ọ' | 'ỏ' | 'õ' | 'ô' | 'ồ' | 'ố' | 'ộ' | 'ổ' | 'ỗ' | 'ơ' | 'ờ' | 'ớ'
            | 'ợ' | 'ở' | 'ỡ' | 'Ò' | 'Ó' | 'Ọ' | 'Ỏ' | 'Õ' | 'Ô' | 'Ồ' | 'Ố' | 'Ộ' | 'Ổ'
            | 'Ỗ' | 'Ơ' | 'Ờ' | 'Ớ' | 'Ợ' | 'Ở' | 'Ỡ' => 'o',
            'ù' | 'ú' | 'ụ' | 'ủ' | 'ũ' | 'ư' | 'ừ' | 'ứ' | 'ự' | 'ử' | 'ữ' | 'Ù' | 'Ú' | 'Ụ'
            | 'Ủ' | 'Ũ' | 'Ư' | 'Ừ' | 'Ứ' | 'Ự' | 'Ử' | 'Ữ' => 'u',
            'ỳ' | 'ý' | 'ỵ' | 'ỷ' | 'ỹ' | 'Ỳ' | 'Ý' | 'Ỵ' | 'Ỷ' | 'Ỹ' => 'y',
            'đ' | 'Đ' => 'd',
            c if c.is_ascii_alphanumeric() => c.to_ascii_lowercase(),
            c if c.is_alphabetic() => {
                for lc in c.to_lowercase() {
                    out.push(lc);
                }
                prev_space = false;
                continue;
            }
            _ => {
                if !prev_space {
                    out.push(' ');
                    prev_space = true;
                }
                continue;
            }
        };
        out.push(mapped);
        prev_space = false;
    }
    if out.ends_with(' ') {
        out.pop();
    }
}

/// Folds Vietnamese diacritics and lowercases ASCII/Latin text for accent-insensitive search & matching.
pub fn fold_vietnamese(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    fold_vietnamese_into(input, &mut out);
    out
}

/// Quality suffix tokens stripped from the end of a channel name during mirror matching.
const QUALITY_SUFFIXES: &[&str] = &["fhd", "uhd", "hd", "sd", "4k", "1080p", "720p", "576p", "480p"];

/// Normalizes a channel display name into a stable mirror-matching key
/// (e.g. `"VTV1 HD"`, `"VTV1"`, `"  vtv1  [FHD]"` all normalize to `"vtv1"`).
pub fn normalize_channel_key(name: &str, strip_quality_suffix: bool) -> String {
    let folded = fold_vietnamese(name);
    if !strip_quality_suffix {
        return folded;
    }
    let mut tokens: Vec<&str> = folded.split_whitespace().collect();
    while tokens.len() > 1
        && tokens
            .last()
            .is_some_and(|last| QUALITY_SUFFIXES.contains(last))
    {
        tokens.pop();
    }
    // Also handle glued quality suffix on short channel names like "vtv1hd" -> "vtv1".
    if tokens.len() == 1 {
        let tok = tokens[0];
        for suf in ["fhd", "uhd", "hd", "sd"] {
            if let Some(stem) = tok.strip_suffix(suf)
                && stem.len() >= 3
                && stem.chars().any(|c| c.is_ascii_digit())
            {
                return stem.to_string();
            }
        }
    }
    tokens.join(" ")
}

/// Computes a stable short key for an individual stream URL + options (used to preserve `LastPlay`).
pub fn stream_key(url: &str, options: &StreamOptions) -> String {
    let mut h = Sha256::new();
    h.update(url.as_bytes());
    if let Some(drm) = options.drm_scheme {
        h.update(b"|drm=");
        h.update(drm.as_str().as_bytes());
    }
    if let Some(k) = &options.decryption_key {
        h.update(b"|key=");
        h.update(k.as_bytes());
    }
    if let Some(r) = &options.headers.referrer {
        h.update(b"|ref=");
        h.update(r.as_bytes());
    }
    if let Some(ua) = &options.headers.user_agent {
        h.update(b"|ua=");
        h.update(ua.as_bytes());
    }
    if let Some(o) = &options.headers.origin {
        h.update(b"|orig=");
        h.update(o.as_bytes());
    }
    if let Some(c) = &options.headers.cookie {
        h.update(b"|cookie=");
        h.update(c.as_bytes());
    }
    for (k, v) in &options.headers.extra {
        h.update(b"|hdr=");
        h.update(k.as_bytes());
        h.update(b"=");
        h.update(v.as_bytes());
    }
    let digest = h.finalize();
    let mut hex = String::with_capacity(16);
    for b in &digest[..8] {
        use std::fmt::Write;
        let _ = write!(hex, "{b:02x}");
    }
    hex
}

/// Aggregates parsed entries across all enabled sources according to each source's `SourceMode`.
///
/// - `SourceMode::Merge`: channels with the same normalized key share one `AggregatedChannel`
///   with multiple deduplicated failover streams in source priority order. Valid HTTP logos
///   automatically fill in when an earlier source had no logo or an unusable relative path.
/// - `SourceMode::Separate`: channels stay scoped to their playlist source (`src:<id>:<key>`)
///   and display under `<source_name> / <group>` (or `<group>` if identical).
pub fn aggregate(batches: &[SourceBatch<'_>], strip_quality_suffix: bool) -> Vec<AggregatedChannel> {
    let mut channels: Vec<AggregatedChannel> = Vec::new();
    let mut index_by_key: HashMap<String, usize> = HashMap::new();

    for batch in batches {
        for entry in batch.entries {
            let norm = normalize_channel_key(&entry.name, strip_quality_suffix);
            let base_key = if !norm.is_empty() {
                norm
            } else if let Some(id) = &entry.tvg_id {
                normalize_channel_key(id, strip_quality_suffix)
            } else {
                stream_key(&entry.url, &entry.options)
            };

            let channel_key = match batch.mode {
                SourceMode::Merge => format!("merge:{base_key}"),
                SourceMode::Separate => format!("src:{}:{base_key}", batch.source_id),
            };

            let skey = stream_key(&entry.url, &entry.options);
            let stream = AggregatedStream {
                source_id: batch.source_id,
                source_name: batch.source_name.to_string(),
                stream_key: skey.clone(),
                url: entry.url.clone(),
                kind: entry.kind,
                options: entry.options.clone(),
            };

            if let Some(&idx) = index_by_key.get(&channel_key) {
                let ch = &mut channels[idx];
                if !ch.streams.iter().any(|s| s.stream_key == skey) {
                    ch.streams.push(stream);
                }
                // Fill missing metadata from mirror sources (especially valid HTTP logos).
                if ch.logo.is_none() && entry.logo.is_some() {
                    ch.logo = entry.logo.clone();
                }
                if ch.tvg_id.is_none() && entry.tvg_id.is_some() {
                    ch.tvg_id = entry.tvg_id.clone();
                }
                if ch.tvg_name.is_none() && entry.tvg_name.is_some() {
                    ch.tvg_name = entry.tvg_name.clone();
                }
                if ch.number == 0
                    && let Some(n) = entry.channel_number
                {
                    ch.number = n;
                }
                if ch.catchup.is_none() && entry.catchup.is_some() {
                    ch.catchup = entry.catchup.clone();
                    ch.catchup_days = entry.catchup_days;
                    ch.catchup_source = entry.catchup_source.clone();
                }
                if ch.video_desc.is_none() && entry.video_desc.is_some() {
                    ch.video_title = entry.video_title.clone();
                    ch.video_desc = entry.video_desc.clone();
                }
                // A channel is only blocked as DRM if ALL its streams require unsupported DRM.
                ch.is_drm = ch.streams.iter().all(|s| {
                    s.options
                        .drm_scheme
                        .is_some_and(DrmScheme::is_unsupported_hardware_drm)
                });
                ch.drm_scheme = if ch.is_drm {
                    ch.streams.first().and_then(|s| s.options.drm_scheme)
                } else {
                    None
                };
                ch.is_acestream = ch.streams.iter().all(|s| s.kind == StreamKind::AceStream);
            } else {
                let group_name = match batch.mode {
                    SourceMode::Merge => entry.group.clone(),
                    SourceMode::Separate => {
                        if entry.group.eq_ignore_ascii_case(batch.source_name)
                            || entry.group == "Uncategorized"
                        {
                            batch.source_name.to_string()
                        } else {
                            format!("{} · {}", batch.source_name, entry.group)
                        }
                    }
                };
                let is_drm = entry
                    .options
                    .drm_scheme
                    .is_some_and(DrmScheme::is_unsupported_hardware_drm);
                let idx = channels.len();
                index_by_key.insert(channel_key.clone(), idx);
                channels.push(AggregatedChannel {
                    channel_key,
                    number: entry.channel_number.unwrap_or(0),
                    name: entry.name.clone(),
                    search_name: fold_vietnamese(&entry.name),
                    group_name,
                    logo: entry.logo.clone(),
                    tvg_id: entry.tvg_id.clone(),
                    tvg_name: entry.tvg_name.clone(),
                    catchup: entry.catchup.clone(),
                    catchup_days: entry.catchup_days,
                    catchup_source: entry.catchup_source.clone(),
                    video_title: entry.video_title.clone(),
                    video_desc: entry.video_desc.clone(),
                    is_drm,
                    drm_scheme: if is_drm { entry.options.drm_scheme } else { None },
                    is_acestream: entry.kind == StreamKind::AceStream,
                    streams: vec![stream],
                });
            }
        }
    }

    // Assign sequential channel numbers to channels that did not specify `tvg-chno`.
    let mut next_num: u32 = 1;
    let used: std::collections::HashSet<u32> = channels
        .iter()
        .map(|c| c.number)
        .filter(|&n| n > 0)
        .collect();
    for ch in &mut channels {
        if ch.number == 0 {
            while used.contains(&next_num) {
                next_num += 1;
            }
            ch.number = next_num;
            next_num += 1;
        }
    }

    channels
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::iptv::m3u::{ParseConfig, parse};

    #[test]
    fn folds_vietnamese_diacritics_for_search() {
        assert_eq!(fold_vietnamese("VTV Cần Thơ"), "vtv can tho");
        assert_eq!(fold_vietnamese("Thể Thao - Đá Bóng"), "the thao da bong");
        assert_eq!(fold_vietnamese("Dặm xanh - The Green Mile"), "dam xanh the green mile");
    }

    #[test]
    fn normalizes_channel_keys_with_quality_suffixes() {
        assert_eq!(normalize_channel_key("VTV1 HD", true), "vtv1");
        assert_eq!(normalize_channel_key("VTV1 [FHD]", true), "vtv1");
        assert_eq!(normalize_channel_key("VTV1", true), "vtv1");
        assert_eq!(normalize_channel_key("vtv1hd", true), "vtv1");
        assert_eq!(normalize_channel_key("VTV1 HD", false), "vtv1 hd");
    }

    #[test]
    fn merges_mirrors_deduplicates_and_backfills_valid_http_logo() {
        let s1 = parse(
            "#EXTM3U\n#EXTINF:-1 group-title=\"VTV\" tvg-logo=\"../Channel/Logo/vtv1.png\",VTV1\nhttps://s1.example/vtv1.m3u8\n",
            ParseConfig::default(),
        );
        let s2 = parse(
            "#EXTM3U\n#EXTINF:-1 group-title=\"VTV\" tvg-logo=\"https://img.example/vtv1.png\",VTV1 HD\nhttps://s2.example/vtv1.m3u8\n#EXTINF:-1 group-title=\"VTV\",VTV1\nhttps://s1.example/vtv1.m3u8\n",
            ParseConfig::default(),
        );
        let separate = parse(
            "#EXTM3U\n#EXTINF:-1 group-title=\"VTV\",VTV1\nrtp://@239.12.251.207:5000\n",
            ParseConfig::default(),
        );

        let batches = [
            SourceBatch {
                source_id: 1,
                source_name: "Server1",
                mode: SourceMode::Merge,
                entries: &s1.entries,
            },
            SourceBatch {
                source_id: 2,
                source_name: "Server2",
                mode: SourceMode::Merge,
                entries: &s2.entries,
            },
            SourceBatch {
                source_id: 3,
                source_name: "Viettel",
                mode: SourceMode::Separate,
                entries: &separate.entries,
            },
        ];

        let agg = aggregate(&batches, true);
        assert_eq!(agg.len(), 2);

        // Merged VTV1 has 2 unique streams and backfilled HTTP logo from Server2
        let merged = &agg[0];
        assert_eq!(merged.channel_key, "merge:vtv1");
        assert_eq!(merged.streams.len(), 2);
        assert_eq!(merged.logo.as_deref(), Some("https://img.example/vtv1.png"));
        assert_eq!(merged.number, 1);

        // Separate Viettel VTV1 stays independent
        let viettel = &agg[1];
        assert_eq!(viettel.channel_key, "src:3:vtv1");
        assert_eq!(viettel.group_name, "Viettel · VTV");
        assert_eq!(viettel.streams.len(), 1);
        assert_eq!(viettel.number, 2);
    }

    #[test]
    fn folds_nfd_vietnamese_and_differentiates_stream_keys_by_headers_and_drm() {
        // NFD decomposed "Việt" (`e` + combining circumflex + combining dot below)
        assert_eq!(fold_vietnamese("Vie\u{0302}\u{0323}t Nam"), "viet nam");

        let mut opt1 = StreamOptions::default();
        opt1.headers.cookie = Some("a=1".into());
        let mut opt2 = StreamOptions::default();
        opt2.headers.cookie = Some("a=2".into());
        let opt3 = StreamOptions {
            drm_scheme: Some(DrmScheme::ClearKey),
            ..Default::default()
        };

        assert_ne!(
            stream_key("https://ex/live.m3u8", &opt1),
            stream_key("https://ex/live.m3u8", &opt2)
        );
        assert_ne!(
            stream_key("https://ex/live.m3u8", &StreamOptions::default()),
            stream_key("https://ex/live.m3u8", &opt3)
        );
    }
}

