//! Optimized concurrent IPTV stream health checker:
//! - Single-request `GET` with bounded prefix read (up to 4 KiB) to reject fake `200 OK` HTML
//!   pages, empty HLS `.m3u8` / DASH `.mpd` manifests, and 0-byte streams without double-RTT penalty.
//! - Per-host concurrency cap (`MAX_CONCURRENT_PER_HOST = 2`) + round-robin host interleaving so
//!   multi-channel IPTV/Xtream servers don't rate-limit (`429`) or drop connections.
//! - Session-level stream-key cache + dead-host circuit breaker (fast-fails hosts with 3+
//!   consecutive transport failures).
//! - Real TCP connect probing for `rtsp://` and `rtmp://` endpoints.
//! - Batch SQLite persistence to eliminate per-row lock contention.
use crate::iptv::m3u::{DrmScheme, ParsedEntry, StreamKind, StreamOptions, resolve_multicast_url};
use crate::iptv::merge::stream_key as compute_stream_key;
use crate::iptv::store::{self as iptv_store, ChannelRecord, ChannelStreamRecord};
use crate::store;
use std::collections::{HashMap, VecDeque};
use std::io::Read;
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

const PROBE_CONNECT_TIMEOUT: Duration = Duration::from_millis(2500);
const PROBE_TOTAL_TIMEOUT: Duration = Duration::from_millis(3500);
const TCP_PROBE_TIMEOUT: Duration = Duration::from_millis(2000);
const MAX_WORKERS: usize = 16;
const MAX_CONCURRENT_PER_HOST: usize = 2;
const DEAD_HOST_THRESHOLD: usize = 3;
const DB_FLUSH_BATCH_SIZE: usize = 24;
const PREFIX_READ_LIMIT: usize = 16 * 1024;
const BINARY_MIN_BYTES: usize = 188;

/// Quality filter applied when importing a playlist source.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ImportQualityFilter {
    /// Import all channels without probing streams.
    #[default]
    All,
    /// Probe streams and import only fast/healthy channels (`Ok` / green).
    OkOnly,
    /// Probe streams and import healthy (`Ok`) + slow (`Slow`) channels; skip dead (`Dead`) only.
    OkAndSlow,
}

impl ImportQualityFilter {
    pub fn allows(self, status: HealthStatus) -> bool {
        match self {
            Self::All => true,
            Self::OkOnly => status == HealthStatus::Ok,
            Self::OkAndSlow => matches!(status, HealthStatus::Ok | HealthStatus::Slow),
        }
    }
}

/// Health classification stored per channel in SQLite.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HealthStatus {
    /// Playable and fast (< 1500 ms).
    Ok,
    /// Reachable but slow (>= 1500 ms) or non-HTTP/TCP-unverifiable transport (raw multicast/AceStream).
    Slow,
    /// All streams failed probe, timed out, returned HTML/empty manifest, or require unsupported DRM.
    Dead,
}

impl HealthStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Slow => "slow",
            Self::Dead => "dead",
        }
    }

    pub fn from_str(s: &str) -> Option<Self> {
        match s {
            "ok" => Some(Self::Ok),
            "slow" => Some(Self::Slow),
            "dead" => Some(Self::Dead),
            _ => None,
        }
    }
}

/// Shared progress & cancellation handle for a running health check or quality-filtered import.
#[derive(Clone)]
pub struct HealthScanHandle {
    pub checked: Arc<AtomicUsize>,
    pub total: Arc<AtomicUsize>,
    pub cancel: Arc<AtomicBool>,
}

impl HealthScanHandle {
    pub fn new(total: usize) -> Self {
        Self {
            checked: Arc::new(AtomicUsize::new(0)),
            total: Arc::new(AtomicUsize::new(total)),
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn set_total(&self, total: usize) {
        self.total.store(total, Ordering::Relaxed);
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    pub fn progress(&self) -> (usize, usize) {
        (
            self.checked.load(Ordering::Relaxed),
            self.total.load(Ordering::Relaxed),
        )
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct HealthScanSummary {
    pub checked: usize,
    pub ok: usize,
    pub slow: usize,
    pub dead: usize,
    pub cancelled: bool,
}

#[derive(Clone, Copy, Debug)]
struct ProbeOutcome {
    status: HealthStatus,
    latency_ms: u32,
    /// True only when TCP/DNS/TLS transport failed (never for HTTP 404/403/HTML), used by the
    /// dead-host circuit breaker.
    transport_failure: bool,
}

/// Coordinates per-host concurrency, session-level deduplication cache, and dead-host circuit breaking.
struct ProbeCoordinator {
    cache: Mutex<HashMap<String, (HealthStatus, u32)>>,
    dead_hosts: Mutex<HashMap<String, usize>>,
    host_inflight: (Mutex<HashMap<String, usize>>, Condvar),
}

struct HostSlotGuard<'a> {
    coord: &'a ProbeCoordinator,
    host: String,
}

impl Drop for HostSlotGuard<'_> {
    fn drop(&mut self) {
        let (lock, cvar) = &self.coord.host_inflight;
        if let Ok(mut map) = lock.lock() {
            if let Some(cnt) = map.get_mut(&self.host) {
                if *cnt <= 1 {
                    map.remove(&self.host);
                } else {
                    *cnt -= 1;
                }
            }
            cvar.notify_all();
        }
    }
}

impl ProbeCoordinator {
    fn new() -> Self {
        Self {
            cache: Mutex::new(HashMap::new()),
            dead_hosts: Mutex::new(HashMap::new()),
            host_inflight: (Mutex::new(HashMap::new()), Condvar::new()),
        }
    }

    fn lookup_cache(&self, key: &str) -> Option<(HealthStatus, u32)> {
        self.cache.lock().ok()?.get(key).copied()
    }

    fn store_cache(&self, key: String, res: (HealthStatus, u32)) {
        if let Ok(mut map) = self.cache.lock() {
            map.insert(key, res);
        }
    }

    fn is_host_dead(&self, host: &str) -> bool {
        if host.is_empty() {
            return false;
        }
        self.dead_hosts
            .lock()
            .ok()
            .and_then(|m| m.get(host).copied())
            .is_some_and(|fails| fails >= DEAD_HOST_THRESHOLD)
    }

    fn record_host_outcome(&self, host: &str, transport_failure: bool) {
        if host.is_empty() {
            return;
        }
        if let Ok(mut map) = self.dead_hosts.lock() {
            if transport_failure {
                let entry = map.entry(host.to_string()).or_insert(0);
                *entry = entry.saturating_add(1);
            } else {
                map.remove(host);
            }
        }
    }

    fn acquire_host_slot<'a>(
        &'a self,
        host: &str,
        cancel: Option<&AtomicBool>,
    ) -> Option<HostSlotGuard<'a>> {
        let (lock, cvar) = &self.host_inflight;
        let mut map = lock.lock().ok()?;
        loop {
            if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                return None;
            }
            let cur = map.get(host).copied().unwrap_or(0);
            if cur < MAX_CONCURRENT_PER_HOST {
                map.insert(host.to_string(), cur + 1);
                return Some(HostSlotGuard {
                    coord: self,
                    host: host.to_string(),
                });
            }
            let (guard, _) = cvar
                .wait_timeout(map, Duration::from_millis(80))
                .ok()?;
            map = guard;
        }
    }
}

fn host_key(raw_url: &str) -> String {
    url::Url::parse(raw_url)
        .ok()
        .and_then(|u| {
            let h = u.host_str()?.to_ascii_lowercase();
            Some(match u.port() {
                Some(p) => format!("{h}:{p}"),
                None => h,
            })
        })
        .unwrap_or_default()
}

/// Reorders items round-robin across hosts (`A1, B1, C1, A2, B2...`) so concurrent workers stay
/// spread across distinct servers rather than piling onto one provider sequentially.
fn interleave_by_host<T>(items: Vec<T>, host_of: impl Fn(&T) -> String) -> Vec<T> {
    if items.len() <= 2 {
        return items;
    }
    let mut order: Vec<String> = Vec::new();
    let mut buckets: HashMap<String, VecDeque<T>> = HashMap::new();
    for item in items {
        let h = host_of(&item);
        if !buckets.contains_key(&h) {
            order.push(h.clone());
        }
        buckets.entry(h).or_default().push_back(item);
    }
    let mut out = Vec::with_capacity(buckets.values().map(VecDeque::len).sum());
    let mut active = order;
    while !active.is_empty() {
        let mut next_active = Vec::with_capacity(active.len());
        for h in active {
            if let Some(q) = buckets.get_mut(&h) {
                if let Some(item) = q.pop_front() {
                    out.push(item);
                }
                if !q.is_empty() {
                    next_active.push(h);
                }
            }
        }
        active = next_active;
    }
    out
}

/// Probes a stream using `ProbeCoordinator` (cache + dead-host circuit breaker + per-host cap).
#[allow(clippy::too_many_arguments)]
fn probe_coordinated(
    stream_key: &str,
    raw_url: &str,
    kind: StreamKind,
    options: &StreamOptions,
    agent: &ureq::Agent,
    udpxy: Option<&str>,
    coord: &ProbeCoordinator,
    cancel: Option<&AtomicBool>,
) -> (HealthStatus, u32) {
    if let Some(cached) = coord.lookup_cache(stream_key) {
        return cached;
    }
    let resolved = resolve_multicast_url(raw_url, udpxy);
    let host = host_key(&resolved);
    if coord.is_host_dead(&host) {
        let res = (HealthStatus::Dead, 0);
        coord.store_cache(stream_key.to_string(), res);
        return res;
    }

    let _slot = if !host.is_empty() {
        match coord.acquire_host_slot(&host, cancel) {
            Some(g) => Some(g),
            None => return (HealthStatus::Dead, 0),
        }
    } else {
        None
    };

    // Re-check cache & dead-host state after waiting for the host slot
    if let Some(cached) = coord.lookup_cache(stream_key) {
        return cached;
    }
    if coord.is_host_dead(&host) {
        let res = (HealthStatus::Dead, 0);
        coord.store_cache(stream_key.to_string(), res);
        return res;
    }

    let outcome = probe_url_with_options(raw_url, kind, options, agent, udpxy);
    coord.record_host_outcome(&host, outcome.transport_failure);
    let res = (outcome.status, outcome.latency_ms);
    coord.store_cache(stream_key.to_string(), res);
    res
}

/// Probes every failover stream of a channel, returning the channel's overall `(HealthStatus, latency_ms)`
/// along with individual `(stream_key, HealthStatus, latency_ms)` results for every mirror source.
fn probe_channel_streams_coordinated(
    streams: &[ChannelStreamRecord],
    agent: &ureq::Agent,
    udpxy: Option<&str>,
    coord: &ProbeCoordinator,
    cancel: Option<&AtomicBool>,
) -> (HealthStatus, u32, Vec<(String, HealthStatus, u32)>) {
    if streams.is_empty() {
        return (HealthStatus::Dead, 0, Vec::new());
    }
    let mut per_stream = Vec::with_capacity(streams.len());
    let mut best: Option<(HealthStatus, u32)> = None;
    for st in streams {
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            break;
        }
        let (status, ms) = if st
            .options
            .drm_scheme
            .is_some_and(DrmScheme::is_unsupported_hardware_drm)
        {
            (HealthStatus::Dead, 0)
        } else {
            probe_coordinated(
                &st.stream_key,
                &st.url,
                st.kind,
                &st.options,
                agent,
                udpxy,
                coord,
                cancel,
            )
        };
        per_stream.push((st.stream_key.clone(), status, ms));
        best = match (best, status) {
            (None, s) => Some((s, ms)),
            (Some((HealthStatus::Ok, b_ms)), HealthStatus::Ok) => {
                Some((HealthStatus::Ok, b_ms.min(ms)))
            }
            (Some((HealthStatus::Ok, b_ms)), _) => Some((HealthStatus::Ok, b_ms)),
            (_, HealthStatus::Ok) => Some((HealthStatus::Ok, ms)),
            (Some((HealthStatus::Slow, b_ms)), HealthStatus::Slow) => {
                Some((HealthStatus::Slow, b_ms.min(ms)))
            }
            (Some((HealthStatus::Slow, b_ms)), _) => Some((HealthStatus::Slow, b_ms)),
            (_, HealthStatus::Slow) => Some((HealthStatus::Slow, ms)),
            (Some((HealthStatus::Dead, b_ms)), HealthStatus::Dead) => {
                Some((HealthStatus::Dead, b_ms))
            }
        };
    }
    let (overall, latency) = best.unwrap_or((HealthStatus::Dead, 0));
    (overall, latency, per_stream)
}

/// Probes a single channel's failover streams and returns its best `(HealthStatus, latency_ms)`.
#[cfg(test)]
pub fn probe_channel_streams(
    streams: &[ChannelStreamRecord],
    agent: &ureq::Agent,
    udpxy: Option<&str>,
) -> (HealthStatus, u32) {
    let coord = ProbeCoordinator::new();
    let (status, ms, _) =
        probe_channel_streams_coordinated(streams, agent, udpxy, &coord, None);
    (status, ms)
}

fn probe_tcp_endpoint(raw_url: &str, default_port: u16) -> ProbeOutcome {
    let settings = store::settings_snapshot();
    // Direct TCP probing cannot traverse an HTTP/SOCKS proxy without leaking the client IP;
    // when a proxy is active, mark RTSP/RTMP as Slow (unverified) rather than bypassing proxy.
    if !settings.proxy.trim().is_empty() {
        return ProbeOutcome {
            status: HealthStatus::Slow,
            latency_ms: 0,
            transport_failure: false,
        };
    }
    let Ok(parsed) = url::Url::parse(raw_url) else {
        return ProbeOutcome {
            status: HealthStatus::Dead,
            latency_ms: 0,
            transport_failure: false,
        };
    };
    let Some(host) = parsed.host_str() else {
        return ProbeOutcome {
            status: HealthStatus::Dead,
            latency_ms: 0,
            transport_failure: false,
        };
    };
    let port = parsed.port().unwrap_or(default_port);
    let t0 = Instant::now();
    let addrs: Vec<_> = match (host, port).to_socket_addrs() {
        Ok(it) => it
            .filter(|a| !settings.ipv4_only || a.is_ipv4())
            .collect(),
        Err(_) => {
            return ProbeOutcome {
                status: HealthStatus::Dead,
                latency_ms: t0.elapsed().as_millis().min(u128::from(u32::MAX)) as u32,
                transport_failure: true,
            };
        }
    };
    for addr in addrs.into_iter().take(2) {
        if TcpStream::connect_timeout(&addr, TCP_PROBE_TIMEOUT).is_ok() {
            let ms = t0.elapsed().as_millis().min(u128::from(u32::MAX)) as u32;
            return ProbeOutcome {
                status: if ms < 1500 {
                    HealthStatus::Ok
                } else {
                    HealthStatus::Slow
                },
                latency_ms: ms,
                transport_failure: false,
            };
        }
    }
    ProbeOutcome {
        status: HealthStatus::Dead,
        latency_ms: t0.elapsed().as_millis().min(u128::from(u32::MAX)) as u32,
        transport_failure: true,
    }
}

fn read_prefix(mut reader: impl Read, target_bytes: usize, stop_at_min: Option<usize>) -> Vec<u8> {
    let mut out = Vec::with_capacity(target_bytes.min(PREFIX_READ_LIMIT));
    let mut chunk = [0u8; 1024];
    while out.len() < target_bytes {
        let remain = (target_bytes - out.len()).min(chunk.len());
        match reader.read(&mut chunk[..remain]) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                out.extend_from_slice(&chunk[..n]);
                if let Some(min_b) = stop_at_min
                    && out.len() >= min_b
                {
                    break;
                }
            }
        }
    }
    out
}

fn looks_like_html(bytes: &[u8]) -> bool {
    let stripped = bytes
        .strip_prefix(&[0xEF, 0xBB, 0xBF])
        .unwrap_or(bytes);
    let trimmed = match stripped.iter().position(|b| !b.is_ascii_whitespace()) {
        Some(i) => &stripped[i..],
        None => return false,
    };
    let head_len = trimmed.len().min(32);
    let lower = String::from_utf8_lossy(&trimmed[..head_len]).to_ascii_lowercase();
    lower.starts_with("<!doctype")
        || lower.starts_with("<html")
        || lower.starts_with("<head")
        || lower.starts_with("<body")
        || lower.starts_with("<script")
}

fn is_valid_hls_manifest(bytes: &[u8]) -> bool {
    let text = String::from_utf8_lossy(bytes);
    let clean = text.trim_start_matches('\u{feff}').trim_start();
    if !clean.starts_with("#EXTM3U") {
        return false;
    }
    // Must contain at least one variant/segment tag or non-comment URI line (rejects empty manifests)
    clean.lines().any(|line| {
        let t = line.trim();
        t.starts_with("#EXTINF:")
            || t.starts_with("#EXT-X-STREAM-INF:")
            || (!t.is_empty() && !t.starts_with('#'))
    })
}

fn is_valid_dash_manifest(bytes: &[u8]) -> bool {
    let text = String::from_utf8_lossy(bytes);
    let lower = text.to_ascii_lowercase();
    lower.contains("<mpd")
}

fn probe_url_with_options(
    raw_url: &str,
    kind: StreamKind,
    options: &StreamOptions,
    agent: &ureq::Agent,
    udpxy: Option<&str>,
) -> ProbeOutcome {
    if options
        .drm_scheme
        .is_some_and(DrmScheme::is_unsupported_hardware_drm)
    {
        return ProbeOutcome {
            status: HealthStatus::Dead,
            latency_ms: 0,
            transport_failure: false,
        };
    }
    let url = resolve_multicast_url(raw_url, udpxy);
    match kind {
        StreamKind::Udp | StreamKind::Rtp
            if !url.starts_with("http://") && !url.starts_with("https://") =>
        {
            return ProbeOutcome {
                status: HealthStatus::Slow,
                latency_ms: 0,
                transport_failure: false,
            };
        }
        StreamKind::AceStream => {
            return ProbeOutcome {
                status: HealthStatus::Slow,
                latency_ms: 0,
                transport_failure: false,
            };
        }
        StreamKind::Rtsp => return probe_tcp_endpoint(&url, 554),
        StreamKind::Rtmp => return probe_tcp_endpoint(&url, 1935),
        _ => {}
    }

    let t0 = Instant::now();
    let mut req = agent.get(&url);
    let ua = options
        .headers
        .user_agent
        .as_deref()
        .and_then(crate::iptv::m3u::sanitize_header_value)
        .unwrap_or_else(|| crate::http::BROWSER_UA.to_string());
    req = req.header("User-Agent", &ua);
    if let Some(r) = options
        .headers
        .referrer
        .as_deref()
        .and_then(crate::iptv::m3u::sanitize_header_value)
    {
        req = req.header("Referer", &r);
    }
    if let Some(o) = options
        .headers
        .origin
        .as_deref()
        .and_then(crate::iptv::m3u::sanitize_header_value)
    {
        req = req.header("Origin", &o);
    }
    if let Some(c) = options
        .headers
        .cookie
        .as_deref()
        .and_then(crate::iptv::m3u::sanitize_header_value)
    {
        req = req.header("Cookie", &c);
    }
    for (k, v) in &options.headers.extra {
        if crate::iptv::m3u::is_valid_header_name(k)
            && let Some(clean_v) = crate::iptv::m3u::sanitize_header_value(v)
        {
            req = req.header(k.trim(), &clean_v);
        }
    }

    let resp = match req.call() {
        Ok(r) => r,
        Err(err) => {
            // Only trip the dead-host circuit breaker on genuine network/transport failures,
            // never on per-stream malformed URLs or HTTP protocol/header errors.
            let is_transport = matches!(
                err,
                ureq::Error::Timeout(_)
                    | ureq::Error::HostNotFound
                    | ureq::Error::ConnectionFailed
                    | ureq::Error::Io(_)
                    | ureq::Error::Tls(_)
            );
            return ProbeOutcome {
                status: HealthStatus::Dead,
                latency_ms: t0.elapsed().as_millis().min(u128::from(u32::MAX)) as u32,
                transport_failure: is_transport,
            };
        }
    };

    let code = resp.status().as_u16();
    if !(200..400).contains(&code) {
        return ProbeOutcome {
            status: HealthStatus::Dead,
            latency_ms: t0.elapsed().as_millis().min(u128::from(u32::MAX)) as u32,
            transport_failure: false,
        };
    }

    let ctype = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();

    // Immediately reject HTML error / domain-for-sale / ISP login pages returning HTTP 200
    if ctype.starts_with("text/html") || ctype.starts_with("application/xhtml") {
        return ProbeOutcome {
            status: HealthStatus::Dead,
            latency_ms: t0.elapsed().as_millis().min(u128::from(u32::MAX)) as u32,
            transport_failure: false,
        };
    }

    let url_path_low = url
        .split(&['?', '#'][..])
        .next()
        .unwrap_or(&url)
        .to_ascii_lowercase();
    let is_hls = url_path_low.ends_with(".m3u8")
        || url_path_low.ends_with(".m3u")
        || ctype.contains("mpegurl");
    let is_dash = url_path_low.ends_with(".mpd") || ctype.contains("dash+xml");

    // Read a small bounded prefix to verify real stream/manifest content without hanging on live TS
    let reader = resp.into_body().into_reader();
    let prefix = if is_hls || is_dash {
        read_prefix(reader, PREFIX_READ_LIMIT, None)
    } else {
        read_prefix(reader, PREFIX_READ_LIMIT, Some(BINARY_MIN_BYTES))
    };

    let elapsed_ms = t0.elapsed().as_millis().min(u128::from(u32::MAX)) as u32;

    if prefix.is_empty() || looks_like_html(&prefix) {
        return ProbeOutcome {
            status: HealthStatus::Dead,
            latency_ms: elapsed_ms,
            transport_failure: false,
        };
    }
    if is_hls && !is_valid_hls_manifest(&prefix) {
        return ProbeOutcome {
            status: HealthStatus::Dead,
            latency_ms: elapsed_ms,
            transport_failure: false,
        };
    }
    if is_dash && !is_valid_dash_manifest(&prefix) {
        return ProbeOutcome {
            status: HealthStatus::Dead,
            latency_ms: elapsed_ms,
            transport_failure: false,
        };
    }

    ProbeOutcome {
        status: if elapsed_ms < 1500 {
            HealthStatus::Ok
        } else {
            HealthStatus::Slow
        },
        latency_ms: elapsed_ms,
        transport_failure: false,
    }
}

fn build_probe_agent() -> (ureq::Agent, Option<String>) {
    let s = store::settings_snapshot();
    let udpxy = (!s.udpxy_url.trim().is_empty()).then(|| s.udpxy_url.clone());

    let mut builder = crate::http::agent_config_builder()
        .ip_family(crate::http::ip_family(&s))
        .http_status_as_error(false)
        .timeout_connect(Some(PROBE_CONNECT_TIMEOUT))
        .timeout_global(Some(PROBE_TOTAL_TIMEOUT));
    if !s.proxy.trim().is_empty()
        && let Ok(proxy) = ureq::Proxy::new(&s.proxy)
    {
        builder = builder.proxy(Some(proxy));
    }
    (builder.build().new_agent(), udpxy)
}

/// Probes parsed playlist entries concurrently and filters them according to `filter`.
/// Supports optional live progress reporting and cancellation via `progress`.
/// Returns `(kept_entries, filtered_out_count, probed_stream_health)`.
pub fn filter_entries_by_quality(
    entries: Vec<ParsedEntry>,
    filter: ImportQualityFilter,
    progress: Option<HealthScanHandle>,
) -> (Vec<ParsedEntry>, usize, Vec<(String, HealthStatus, u32)>) {
    if filter == ImportQualityFilter::All || entries.is_empty() {
        return (entries, 0, Vec::new());
    }
    let (agent, udpxy) = build_probe_agent();
    filter_entries_with_agent(entries, filter, &agent, udpxy.as_deref(), progress)
}

fn filter_entries_with_agent(
    entries: Vec<ParsedEntry>,
    filter: ImportQualityFilter,
    agent: &ureq::Agent,
    udpxy: Option<&str>,
    progress: Option<HealthScanHandle>,
) -> (Vec<ParsedEntry>, usize, Vec<(String, HealthStatus, u32)>) {
    let total = entries.len();
    if let Some(p) = &progress {
        p.set_total(total);
    }

    // Build interleaved index order across hosts while preserving original order on output
    let work_indices: Vec<usize> = interleave_by_host((0..total).collect(), |&idx| {
        let url = resolve_multicast_url(&entries[idx].url, udpxy);
        host_key(&url)
    });

    let results: Vec<Mutex<Option<(HealthStatus, u32)>>> =
        (0..total).map(|_| Mutex::new(None)).collect();
    let cursor = AtomicUsize::new(0);
    let coord = ProbeCoordinator::new();
    let workers = MAX_WORKERS.min(total).max(1);
    let cancel_flag = progress.as_ref().map(|p| p.cancel.clone());

    std::thread::scope(|scope| {
        for _ in 0..workers {
            let entries_ref = &entries;
            let work_ref = &work_indices;
            let results_ref = &results;
            let cursor_ref = &cursor;
            let coord_ref = &coord;
            let progress_ref = &progress;
            let cancel_ref = cancel_flag.as_deref();
            scope.spawn(move || loop {
                if cancel_ref.is_some_and(|c| c.load(Ordering::Relaxed)) {
                    break;
                }
                let pos = cursor_ref.fetch_add(1, Ordering::Relaxed);
                let Some(&idx) = work_ref.get(pos) else {
                    break;
                };
                let entry = &entries_ref[idx];
                let skey = compute_stream_key(&entry.url, &entry.options);
                let (status, ms) = probe_coordinated(
                    &skey,
                    &entry.url,
                    entry.kind,
                    &entry.options,
                    agent,
                    udpxy,
                    coord_ref,
                    cancel_ref,
                );
                if let Ok(mut slot) = results_ref[idx].lock() {
                    *slot = Some((status, ms));
                }
                if let Some(p) = progress_ref {
                    p.checked.fetch_add(1, Ordering::Relaxed);
                }
            });
        }
    });

    let mut kept = Vec::with_capacity(total);
    let mut probed_health = Vec::with_capacity(total);
    let mut filtered_out = 0usize;

    for (entry, cell) in entries.into_iter().zip(results) {
        let (status, ms) = cell
            .into_inner()
            .ok()
            .flatten()
            .unwrap_or((HealthStatus::Dead, 0));
        if filter.allows(status) {
            probed_health.push((compute_stream_key(&entry.url, &entry.options), status, ms));
            kept.push(entry);
        } else {
            filtered_out += 1;
        }
    }

    (kept, filtered_out, probed_health)
}

/// Runs a bounded parallel health check over `channels`, persisting results in SQLite batches.
/// Blocking operation — call on a background worker thread.
pub fn run_health_scan(
    channels: Vec<ChannelRecord>,
    handle: HealthScanHandle,
) -> HealthScanSummary {
    if channels.is_empty() {
        return HealthScanSummary::default();
    }
    let (agent, udpxy) = build_probe_agent();

    let raw_jobs: Vec<(String, Vec<ChannelStreamRecord>)> = channels
        .into_iter()
        .map(|ch| {
            let streams = iptv_store::channel_streams(ch.id);
            (ch.channel_key, streams)
        })
        .collect();

    // Interleave jobs across hosts to avoid bursting a single provider server
    let jobs = Arc::new(interleave_by_host(raw_jobs, |(_, streams)| {
        streams
            .first()
            .map(|s| host_key(&resolve_multicast_url(&s.url, udpxy.as_deref())))
            .unwrap_or_default()
    }));

    let cursor = Arc::new(AtomicUsize::new(0));
    let ok_cnt = Arc::new(AtomicUsize::new(0));
    let slow_cnt = Arc::new(AtomicUsize::new(0));
    let dead_cnt = Arc::new(AtomicUsize::new(0));
    let coord = Arc::new(ProbeCoordinator::new());

    type PendingBatch = (
        Vec<(String, HealthStatus, u32)>,
        Vec<(String, HealthStatus, u32)>,
    );
    let pending: Arc<Mutex<PendingBatch>> = Arc::new(Mutex::new((Vec::new(), Vec::new())));

    let flush_pending = |pending: &Mutex<PendingBatch>, force: bool| {
        let batch = {
            let Ok(mut guard) = pending.lock() else {
                return;
            };
            if !force && guard.0.len() < DB_FLUSH_BATCH_SIZE {
                return;
            }
            if guard.0.is_empty() && guard.1.is_empty() {
                return;
            }
            (std::mem::take(&mut guard.0), std::mem::take(&mut guard.1))
        };
        let _ = iptv_store::set_health_batch(&batch.0, &batch.1);
    };

    let worker_count = MAX_WORKERS.min(jobs.len()).max(1);
    std::thread::scope(|scope| {
        for _ in 0..worker_count {
            let jobs = jobs.clone();
            let cursor = cursor.clone();
            let handle = handle.clone();
            let agent = agent.clone();
            let udpxy = udpxy.clone();
            let ok_cnt = ok_cnt.clone();
            let slow_cnt = slow_cnt.clone();
            let dead_cnt = dead_cnt.clone();
            let coord = coord.clone();
            let pending = pending.clone();

            scope.spawn(move || loop {
                if handle.is_cancelled() {
                    break;
                }
                let idx = cursor.fetch_add(1, Ordering::Relaxed);
                let Some((channel_key, streams)) = jobs.get(idx) else {
                    break;
                };
                let (status, latency_ms, per_stream) = probe_channel_streams_coordinated(
                    streams,
                    &agent,
                    udpxy.as_deref(),
                    &coord,
                    Some(&handle.cancel),
                );
                if handle.is_cancelled() {
                    break;
                }
                if let Ok(mut guard) = pending.lock() {
                    guard.0.push((channel_key.clone(), status, latency_ms));
                    guard.1.extend(per_stream);
                }
                flush_pending(&pending, false);
                match status {
                    HealthStatus::Ok => ok_cnt.fetch_add(1, Ordering::Relaxed),
                    HealthStatus::Slow => slow_cnt.fetch_add(1, Ordering::Relaxed),
                    HealthStatus::Dead => dead_cnt.fetch_add(1, Ordering::Relaxed),
                };
                handle.checked.fetch_add(1, Ordering::Relaxed);
            });
        }
    });

    // Final flush of remaining buffered results
    flush_pending(&pending, true);

    HealthScanSummary {
        checked: handle.checked.load(Ordering::Relaxed),
        ok: ok_cnt.load(Ordering::Relaxed),
        slow: slow_cnt.load(Ordering::Relaxed),
        dead: dead_cnt.load(Ordering::Relaxed),
        cancelled: handle.is_cancelled(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::iptv::m3u::StreamOptions;
    use std::io::{BufRead, BufReader, Write};
    use std::net::{Ipv4Addr, TcpListener};

    fn spawn_mock_http(count: usize) -> (std::net::SocketAddr, std::thread::JoinHandle<()>) {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            for _ in 0..count {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(&stream);
                let mut req_line = String::new();
                let _ = reader.read_line(&mut req_line);
                let mut line = String::new();
                loop {
                    line.clear();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                }
                if req_line.contains("/ok.m3u8") {
                    let body = b"#EXTM3U\n#EXTINF:6,\nseg1.ts\n";
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/vnd.apple.mpegurl\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes());
                    let _ = stream.write_all(body);
                } else if req_line.contains("/empty.m3u8") {
                    let body = b"#EXTM3U\n#EXT-X-VERSION:3\n";
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/vnd.apple.mpegurl\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes());
                    let _ = stream.write_all(body);
                } else if req_line.contains("/html_fake") {
                    let body = b"<!DOCTYPE html><html><body>This domain is for sale</body></html>";
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes());
                    let _ = stream.write_all(body);
                } else if req_line.contains("/ok") {
                    let body = vec![0x47u8; 256];
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: video/mp2t\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes());
                    let _ = stream.write_all(&body);
                } else {
                    let _ = stream.write_all(
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    );
                }
            }
        });
        (addr, handle)
    }

    #[test]
    fn probes_live_http_200_and_rejects_html_empty_m3u8_and_404() {
        let (addr, server) = spawn_mock_http(4);
        let agent = crate::http::agent_config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(3)))
            .build()
            .new_agent();

        let make = |path: &str| ChannelStreamRecord {
            id: 1,
            channel_id: 1,
            source_id: 1,
            source_name: "Test".into(),
            stream_key: path.into(),
            url: format!("http://{addr}{path}"),
            kind: StreamKind::Http,
            options: StreamOptions::default(),
            health_status: None,
            health_latency_ms: 0,
        };

        assert_eq!(probe_channel_streams(&[make("/ok.m3u8")], &agent, None).0, HealthStatus::Ok);
        assert_eq!(probe_channel_streams(&[make("/empty.m3u8")], &agent, None).0, HealthStatus::Dead);
        assert_eq!(probe_channel_streams(&[make("/html_fake")], &agent, None).0, HealthStatus::Dead);
        assert_eq!(probe_channel_streams(&[make("/missing")], &agent, None).0, HealthStatus::Dead);

        server.join().unwrap();
    }

    #[test]
    fn filters_parsed_entries_by_import_quality() {
        let (addr, server) = spawn_mock_http(4);
        let agent = crate::http::agent_config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(3)))
            .build()
            .new_agent();

        let mk = |name: &str, url: String, kind: StreamKind| ParsedEntry {
            name: name.into(),
            url,
            kind,
            group: "Test".into(),
            logo: None,
            tvg_id: None,
            tvg_name: None,
            channel_number: None,
            catchup: None,
            catchup_days: None,
            catchup_source: None,
            video_title: None,
            video_desc: None,
            options: StreamOptions::default(),
        };

        let entries = vec![
            mk("Fast", format!("http://{addr}/ok"), StreamKind::Http),
            mk("SlowUdp", "udp://@225.1.1.1:30120".into(), StreamKind::Udp),
            mk("Dead", format!("http://{addr}/dead"), StreamKind::Http),
        ];

        // OkOnly keeps only Fast (drops SlowUdp + Dead)
        let (ok_only, dropped1, _) = filter_entries_with_agent(
            entries.clone(),
            ImportQualityFilter::OkOnly,
            &agent,
            None,
            None,
        );
        assert_eq!(ok_only.len(), 1);
        assert_eq!(ok_only[0].name, "Fast");
        assert_eq!(dropped1, 2);

        // OkAndSlow keeps Fast + SlowUdp (drops only Dead)
        let (ok_slow, dropped2, _) = filter_entries_with_agent(
            entries,
            ImportQualityFilter::OkAndSlow,
            &agent,
            None,
            None,
        );
        assert_eq!(ok_slow.len(), 2);
        assert_eq!(ok_slow[0].name, "Fast");
        assert_eq!(ok_slow[1].name, "SlowUdp");
        assert_eq!(dropped2, 1);

        server.join().unwrap();
    }

    #[test]
    fn interleaves_jobs_round_robin_across_hosts_and_trips_dead_host_breaker() {
        let items = vec!["a1", "a2", "a3", "b1", "b2", "c1"];
        let out = interleave_by_host(items, |s| s[..1].to_string());
        assert_eq!(out, vec!["a1", "b1", "c1", "a2", "b2", "a3"]);

        let coord = ProbeCoordinator::new();
        assert!(!coord.is_host_dead("dead.invalid:80"));
        for _ in 0..DEAD_HOST_THRESHOLD {
            coord.record_host_outcome("dead.invalid:80", true);
        }
        assert!(coord.is_host_dead("dead.invalid:80"));
        // A non-transport response resets the host breaker
        coord.record_host_outcome("dead.invalid:80", false);
        assert!(!coord.is_host_dead("dead.invalid:80"));
    }
}
