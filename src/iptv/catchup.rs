//! Catch-up TV URL builder supporting standard IPTV archive protocols:
//! `default`, `append`, `shift`, and `flussonic` (archive / timeshift).
use chrono::{DateTime, TimeZone, Utc};

/// Builds a Catch-up replay URL for a programme `[start_ts, stop_ts]` (UTC seconds) on a channel
/// whose M3U metadata declared `catchup` and optional `catchup-source`.
///
/// Returns `None` if the channel has no catch-up support or the live URL is not HTTP(S).
pub fn build_catchup_url(
    live_url: &str,
    catchup_mode: Option<&str>,
    catchup_source: Option<&str>,
    start_ts: i64,
    stop_ts: i64,
) -> Option<String> {
    let url = live_url.trim();
    if !is_valid_http_url(url) {
        return None;
    }
    let mode = catchup_mode?.trim().to_ascii_lowercase();
    if mode.is_empty() {
        return None;
    }
    let duration = (stop_ts - start_ts).max(60);
    let now_ts = Utc::now().timestamp();
    let offset = (now_ts - start_ts).max(0);

    let candidate = match mode.as_str() {
        "default" => {
            let src = catchup_source.map(str::trim).filter(|s| !s.is_empty())?;
            expand_placeholders(src, start_ts, stop_ts, duration, offset)
        }
        "append" => {
            let suffix = catchup_source.map(str::trim).filter(|s| !s.is_empty())?;
            let expanded = expand_placeholders(suffix, start_ts, stop_ts, duration, offset);
            join_url_suffix(url, &expanded)
        }
        "shift" => {
            let suffix = if let Some(src) = catchup_source.map(str::trim).filter(|s| !s.is_empty()) {
                expand_placeholders(src, start_ts, stop_ts, duration, offset)
            } else {
                format!("utc={start_ts}&lutc={now_ts}")
            };
            join_url_suffix(url, &suffix)
        }
        "flussonic" | "flussonic-hls" | "flussonic-ts" | "fs" => {
            if let Some(src) = catchup_source.map(str::trim).filter(|s| !s.is_empty()) {
                expand_placeholders(src, start_ts, stop_ts, duration, offset)
            } else {
                build_flussonic_url(url, start_ts, duration)
            }
        }
        _ => {
            // Unknown mode but explicit catchup-source template provided: expand it cleanly.
            let src = catchup_source.map(str::trim).filter(|s| !s.is_empty())?;
            expand_placeholders(src, start_ts, stop_ts, duration, offset)
        }
    };

    is_valid_http_url(&candidate).then_some(candidate)
}

fn is_valid_http_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || crate::iptv::m3u::contains_control_chars(trimmed)
        || trimmed.starts_with("\\\\")
    {
        return false;
    }
    url::Url::parse(trimmed)
        .ok()
        .is_some_and(|u| matches!(u.scheme(), "http" | "https") && u.has_host())
}

fn join_url_suffix(base: &str, suffix: &str) -> String {
    if is_valid_http_url(suffix) {
        return suffix.to_string();
    }
    if suffix.starts_with('?') || suffix.starts_with('&') || suffix.starts_with('/') {
        if base.contains('?') && suffix.starts_with('?') {
            format!("{base}&{}", &suffix[1..])
        } else {
            format!("{base}{suffix}")
        }
    } else if base.contains('?') {
        format!("{base}&{suffix}")
    } else {
        format!("{base}?{suffix}")
    }
}

/// Converts a live Flussonic URL such as `https://host/ch/index.m3u8` or `https://host/ch/mpegts`
/// into `https://host/ch/archive-{start}-{duration}.m3u8` (preserving query tokens).
fn build_flussonic_url(live_url: &str, start_ts: i64, duration: i64) -> String {
    let (path_part, query_part) = match live_url.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (live_url, None),
    };
    let rewritten = if let Some(prefix) = path_part.strip_suffix("/index.m3u8") {
        format!("{prefix}/archive-{start_ts}-{duration}.m3u8")
    } else if let Some(prefix) = path_part.strip_suffix("/video.m3u8") {
        format!("{prefix}/archive-{start_ts}-{duration}.m3u8")
    } else if let Some(prefix) = path_part.strip_suffix("/mono.m3u8") {
        format!("{prefix}/archive-{start_ts}-{duration}.m3u8")
    } else if let Some(prefix) = path_part.strip_suffix("/mpegts") {
        format!("{prefix}/timeshift_abs-{start_ts}.ts")
    } else {
        format!("{path_part}?utc={start_ts}&lutc={}", Utc::now().timestamp())
    };
    match query_part {
        Some(q) if rewritten.contains('?') => format!("{rewritten}&{q}"),
        Some(q) => format!("{rewritten}?{q}"),
        None => rewritten,
    }
}

fn expand_placeholders(
    template: &str,
    start_ts: i64,
    stop_ts: i64,
    duration: i64,
    offset: i64,
) -> String {
    let start_dt: DateTime<Utc> = Utc
        .timestamp_opt(start_ts, 0)
        .single()
        .unwrap_or_else(Utc::now);
    let stop_dt: DateTime<Utc> = Utc
        .timestamp_opt(stop_ts, 0)
        .single()
        .unwrap_or_else(Utc::now);
    let now_ts = Utc::now().timestamp();

    template
        .replace("${start}", &start_ts.to_string())
        .replace("${timestamp}", &start_ts.to_string())
        .replace("{utc}", &start_ts.to_string())
        .replace("${end}", &stop_ts.to_string())
        .replace("{utcend}", &stop_ts.to_string())
        .replace("${lutc}", &now_ts.to_string())
        .replace("{lutc}", &now_ts.to_string())
        .replace("${duration}", &duration.to_string())
        .replace("{duration}", &duration.to_string())
        .replace("${offset}", &offset.to_string())
        .replace("${(b)Y}", &start_dt.format("%Y").to_string())
        .replace("${(b)m}", &start_dt.format("%m").to_string())
        .replace("${(b)d}", &start_dt.format("%d").to_string())
        .replace("${(b)H}", &start_dt.format("%H").to_string())
        .replace("${(b)M}", &start_dt.format("%M").to_string())
        .replace("${(b)S}", &start_dt.format("%S").to_string())
        .replace("${(e)Y}", &stop_dt.format("%Y").to_string())
        .replace("${(e)m}", &stop_dt.format("%m").to_string())
        .replace("${(e)d}", &stop_dt.format("%d").to_string())
        .replace("${(e)H}", &stop_dt.format("%H").to_string())
        .replace("${(e)M}", &stop_dt.format("%M").to_string())
        .replace("${(e)S}", &stop_dt.format("%S").to_string())
        .replace("{Y}", &start_dt.format("%Y").to_string())
        .replace("{m}", &start_dt.format("%m").to_string())
        .replace("{d}", &start_dt.format("%d").to_string())
        .replace("{H}", &start_dt.format("%H").to_string())
        .replace("{M}", &start_dt.format("%M").to_string())
        .replace("{S}", &start_dt.format("%S").to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_default_append_shift_and_flussonic_catchup_urls() {
        let start = 1_700_000_000i64;
        let stop = start + 3600;

        // default
        let u_def = build_catchup_url(
            "https://tv.ex/live/1.m3u8",
            Some("default"),
            Some("https://tv.ex/archive/1.m3u8?start=${start}&end=${end}&dur=${duration}"),
            start,
            stop,
        )
        .unwrap();
        assert_eq!(
            u_def,
            "https://tv.ex/archive/1.m3u8?start=1700000000&end=1700003600&dur=3600"
        );

        // append
        let u_app = build_catchup_url(
            "https://tv.ex/live/1.m3u8?token=abc",
            Some("append"),
            Some("?utc=${start}&duration=${duration}"),
            start,
            stop,
        )
        .unwrap();
        assert_eq!(
            u_app,
            "https://tv.ex/live/1.m3u8?token=abc&utc=1700000000&duration=3600"
        );

        // shift
        let u_shift = build_catchup_url(
            "https://tv.ex/live/1.m3u8",
            Some("shift"),
            None,
            start,
            stop,
        )
        .unwrap();
        assert!(u_shift.starts_with("https://tv.ex/live/1.m3u8?utc=1700000000&lutc="));

        // flussonic
        let u_fl = build_catchup_url(
            "https://tv.ex/vtv1/index.m3u8?token=xyz",
            Some("flussonic"),
            None,
            start,
            stop,
        )
        .unwrap();
        assert_eq!(
            u_fl,
            "https://tv.ex/vtv1/archive-1700000000-3600.m3u8?token=xyz"
        );
    }

    #[test]
    fn rejects_non_http_and_control_char_catchup_sources() {
        assert!(build_catchup_url(
            "https://tv.ex/live/1.m3u8",
            Some("default"),
            Some("file:///etc/passwd"),
            1_700_000_000,
            1_700_003_600,
        )
        .is_none());
        assert!(build_catchup_url(
            "https://tv.ex/live/1.m3u8",
            Some("default"),
            Some("lavfi://testsrc"),
            1_700_000_000,
            1_700_003_600,
        )
        .is_none());
        assert!(build_catchup_url(
            "https://tv.ex/live/1.m3u8",
            Some("default"),
            Some("\\\\attacker\\share\\video.ts"),
            1_700_000_000,
            1_700_003_600,
        )
        .is_none());
        assert!(build_catchup_url(
            "https://tv.ex/live/1.m3u8",
            Some("default"),
            Some("https://tv.ex/a.m3u8\r\nX-Evil: 1"),
            1_700_000_000,
            1_700_003_600,
        )
        .is_none());
    }
}

