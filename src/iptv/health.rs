//! Concurrent IPTV stream health checker (bounded worker pool, short HTTP timeout, cancellable).
use crate::iptv::m3u::{DrmScheme, StreamKind, resolve_multicast_url};
use crate::iptv::store::{self as iptv_store, ChannelRecord, ChannelStreamRecord};
use crate::store;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

const PROBE_TIMEOUT: Duration = Duration::from_millis(3500);
const MAX_WORKERS: usize = 8;

/// Health classification stored per channel in SQLite.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HealthStatus {
    /// Playable and fast (< 1500 ms).
    Ok,
    /// Reachable but slow (>= 1500 ms) or non-HTTP transport (multicast/AceStream).
    Slow,
    /// All streams failed HTTP probe, timed out, or require unsupported DRM.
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

/// Shared progress & cancellation handle for a running health check scan.
#[derive(Clone)]
pub struct HealthScanHandle {
    pub checked: Arc<AtomicUsize>,
    pub total: usize,
    pub cancel: Arc<AtomicBool>,
}

impl HealthScanHandle {
    pub fn new(total: usize) -> Self {
        Self {
            checked: Arc::new(AtomicUsize::new(0)),
            total,
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    pub fn progress(&self) -> (usize, usize) {
        (self.checked.load(Ordering::Relaxed), self.total)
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

/// Probes every failover stream of a channel, returning the channel's overall `(HealthStatus, latency_ms)`
/// along with individual `(stream_key, HealthStatus, latency_ms)` results for every mirror source.
pub fn probe_channel_streams_detailed(
    streams: &[ChannelStreamRecord],
    agent: &ureq::Agent,
    udpxy: Option<&str>,
) -> (HealthStatus, u32, Vec<(String, HealthStatus, u32)>) {
    if streams.is_empty() {
        return (HealthStatus::Dead, 0, Vec::new());
    }
    let mut per_stream = Vec::with_capacity(streams.len());
    let mut best: Option<(HealthStatus, u32)> = None;
    for st in streams {
        let (status, ms) = if st
            .options
            .drm_scheme
            .is_some_and(DrmScheme::is_unsupported_hardware_drm)
        {
            (HealthStatus::Dead, 0)
        } else {
            probe_single_stream(st, agent, udpxy)
        };
        per_stream.push((st.stream_key.clone(), status, ms));
        best = match (best, status) {
            (None, s) => Some((s, ms)),
            (Some((HealthStatus::Ok, b_ms)), HealthStatus::Ok) => {
                Some((HealthStatus::Ok, b_ms.min(ms)))
            }
            (Some((HealthStatus::Ok, b_ms)), _) => Some((HealthStatus::Ok, b_ms)),
            (_, HealthStatus::Ok) => Some((HealthStatus::Ok, ms)),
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
    let (status, ms, _) = probe_channel_streams_detailed(streams, agent, udpxy);
    (status, ms)
}

fn probe_single_stream(
    st: &ChannelStreamRecord,
    agent: &ureq::Agent,
    udpxy: Option<&str>,
) -> (HealthStatus, u32) {
    let url = resolve_multicast_url(&st.url, udpxy);
    match st.kind {
        StreamKind::Udp | StreamKind::Rtp if !url.starts_with("http://") && !url.starts_with("https://") => {
            // Raw multicast cannot be HTTP-probed without opening a multicast socket.
            return (HealthStatus::Slow, 0);
        }
        StreamKind::AceStream | StreamKind::Rtmp | StreamKind::Rtsp => {
            return (HealthStatus::Slow, 0);
        }
        _ => {}
    }

    let t0 = Instant::now();
    // Try lightweight HEAD first; if server rejects HEAD (405/403/501), fallback to GET Range 0-0.
    let status_code = send_probe(agent.head(&url), st)
        .filter(|&code| code != 405 && code != 501 && code != 403)
        .or_else(|| send_probe(agent.get(&url).header("Range", "bytes=0-0"), st));

    let elapsed_ms = t0.elapsed().as_millis().min(u128::from(u32::MAX)) as u32;
    match status_code {
        Some(code) if (200..400).contains(&code) => {
            if elapsed_ms < 1500 {
                (HealthStatus::Ok, elapsed_ms)
            } else {
                (HealthStatus::Slow, elapsed_ms)
            }
        }
        _ => (HealthStatus::Dead, elapsed_ms),
    }
}

fn send_probe(
    mut req: ureq::RequestBuilder<ureq::typestate::WithoutBody>,
    st: &ChannelStreamRecord,
) -> Option<u16> {
    let ua = st
        .options
        .headers
        .user_agent
        .as_deref()
        .unwrap_or(crate::http::BROWSER_UA);
    req = req.header("User-Agent", ua);
    if let Some(r) = &st.options.headers.referrer {
        req = req.header("Referer", r);
    }
    if let Some(o) = &st.options.headers.origin {
        req = req.header("Origin", o);
    }
    if let Some(c) = &st.options.headers.cookie {
        req = req.header("Cookie", c);
    }
    for (k, v) in &st.options.headers.extra {
        req = req.header(k.as_str(), v.as_str());
    }
    req.call().ok().map(|resp| resp.status().as_u16())
}

/// Runs a bounded parallel health check over `channels`, persisting each channel's result to SQLite.
/// Blocking operation — call on a background worker thread.
pub fn run_health_scan(
    channels: Vec<ChannelRecord>,
    handle: HealthScanHandle,
) -> HealthScanSummary {
    if channels.is_empty() {
        return HealthScanSummary::default();
    }
    let s = store::settings_snapshot();
    let udpxy = (!s.udpxy_url.trim().is_empty()).then(|| s.udpxy_url.clone());

    let mut builder = ureq::Agent::config_builder()
        .ip_family(crate::http::ip_family(&s))
        .http_status_as_error(false)
        .timeout_global(Some(PROBE_TIMEOUT));
    if !s.proxy.trim().is_empty()
        && let Ok(proxy) = ureq::Proxy::new(&s.proxy)
    {
        builder = builder.proxy(Some(proxy));
    }
    let agent = builder.build().new_agent();

    let jobs: Vec<(String, Vec<ChannelStreamRecord>)> = channels
        .into_iter()
        .map(|ch| {
            let streams = iptv_store::channel_streams(ch.id);
            (ch.channel_key, streams)
        })
        .collect();

    let cursor = Arc::new(AtomicUsize::new(0));
    let ok_cnt = Arc::new(AtomicUsize::new(0));
    let slow_cnt = Arc::new(AtomicUsize::new(0));
    let dead_cnt = Arc::new(AtomicUsize::new(0));
    let jobs = Arc::new(jobs);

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

            scope.spawn(move || loop {
                if handle.cancel.load(Ordering::Relaxed) {
                    break;
                }
                let idx = cursor.fetch_add(1, Ordering::Relaxed);
                let Some((channel_key, streams)) = jobs.get(idx) else {
                    break;
                };
                let (status, latency_ms, per_stream) =
                    probe_channel_streams_detailed(streams, &agent, udpxy.as_deref());
                for (skey, st, ms) in per_stream {
                    let _ = iptv_store::set_stream_health(&skey, st, ms);
                }
                let _ = iptv_store::set_channel_health(channel_key, status, latency_ms);
                match status {
                    HealthStatus::Ok => ok_cnt.fetch_add(1, Ordering::Relaxed),
                    HealthStatus::Slow => slow_cnt.fetch_add(1, Ordering::Relaxed),
                    HealthStatus::Dead => dead_cnt.fetch_add(1, Ordering::Relaxed),
                };
                handle.checked.fetch_add(1, Ordering::Relaxed);
            });
        }
    });

    HealthScanSummary {
        checked: handle.checked.load(Ordering::Relaxed),
        ok: ok_cnt.load(Ordering::Relaxed),
        slow: slow_cnt.load(Ordering::Relaxed),
        dead: dead_cnt.load(Ordering::Relaxed),
        cancelled: handle.cancel.load(Ordering::Relaxed),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::iptv::m3u::StreamOptions;
    use std::io::{BufRead, BufReader, Write};
    use std::net::{Ipv4Addr, TcpListener};

    #[test]
    fn probes_live_http_200_and_dead_http_404_streams() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            for _ in 0..2 {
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
                if req_line.contains("/ok") {
                    let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                } else {
                    let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                }
            }
        });

        let agent = ureq::Agent::config_builder()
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

        let (st_ok, _) = probe_channel_streams(&[make("/ok")], &agent, None);
        assert_eq!(st_ok, HealthStatus::Ok);

        let (st_dead, _) = probe_channel_streams(&[make("/missing")], &agent, None);
        assert_eq!(st_dead, HealthStatus::Dead);

        server.join().unwrap();
    }
}

