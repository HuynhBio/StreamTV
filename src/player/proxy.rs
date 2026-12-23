//! Lightweight local HTTP proxy bridge for `libmpv` when SOCKS5 proxy routing is configured.
//!
//! `libmpv` natively speaks HTTP proxies (`http-proxy`), but not SOCKS5. When the user configures
//! a `socks5://` / `socks4://` proxy, this local loopback server bridges HTTP GET requests
//! through `ureq` (which has native SOCKS proxy + IPv4-only support) and streams bytes directly
//! to `libmpv` while rewriting relative HLS playlist URLs to stay on the proxy.

use crate::http::{NetworkAgent, is_safe_public_http_url};
use crate::iptv::m3u;
use crate::player::controller::StreamHeaders;
use crate::store;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;
use ureq::ResponseExt;
use url::Url;

const MAX_REGISTRY_ENTRIES: usize = 2048;
const MAX_ACTIVE_CLIENTS: usize = 32;
const MAX_REQUEST_LINE_BYTES: usize = 8192;
const MAX_REQUEST_HEADERS: usize = 64;

#[derive(Clone, PartialEq, Eq)]
struct Origin {
    scheme: String,
    host: String,
    port: Option<u16>,
}

impl Origin {
    fn from_url(u: &Url) -> Self {
        Self {
            scheme: u.scheme().to_ascii_lowercase(),
            host: u.host_str().unwrap_or_default().to_ascii_lowercase(),
            port: u.port_or_known_default(),
        }
    }
}

struct Entry {
    url: String,
    headers: StreamHeaders,
    origin: Option<Origin>,
    allow_non_public: bool,
}

struct ProxyServer {
    port: u16,
    token: String,
    entries: Mutex<HashMap<u64, Entry>>,
    next_id: AtomicU64,
    active_clients: AtomicUsize,
}

static SERVER: OnceLock<Option<ProxyServer>> = OnceLock::new();

/// Returns whether a configured proxy requires local HTTP bridging for `libmpv`.
pub fn needs_socks_bridge(proxy: &str) -> bool {
    let p = proxy.trim().to_ascii_lowercase();
    p.starts_with("socks4://") || p.starts_with("socks5://") || p.starts_with("socks5h://")
}

fn is_m3u8_url(raw: &str) -> bool {
    Url::parse(raw)
        .ok()
        .is_some_and(|u| u.path().to_ascii_lowercase().ends_with(".m3u8"))
}

/// Registers an upstream HTTP(S) stream on the local proxy and returns an authenticated
/// `http://127.0.0.1:<port>/s/<token>/<id>` URL.
pub fn local_url(upstream: &str, headers: &StreamHeaders) -> Option<String> {
    let parsed = Url::parse(upstream).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") || !parsed.has_host() {
        return None;
    }
    let origin = Origin::from_url(&parsed);
    let allow_non_public = !is_safe_public_http_url(upstream);
    register_url(upstream, headers, Some(origin), allow_non_public)
}

fn register_url(
    upstream: &str,
    headers: &StreamHeaders,
    origin: Option<Origin>,
    allow_non_public: bool,
) -> Option<String> {
    let srv = server()?;
    let id = srv.next_id.fetch_add(1, Ordering::Relaxed);
    {
        let mut map = srv.entries.lock();
        if map.len() >= MAX_REGISTRY_ENTRIES {
            let min_keep = id.saturating_sub((MAX_REGISTRY_ENTRIES / 2) as u64);
            map.retain(|&k, _| k >= min_keep);
        }
        map.insert(
            id,
            Entry {
                url: upstream.to_string(),
                headers: headers.clone(),
                origin,
                allow_non_public,
            },
        );
    }
    let ext = if is_m3u8_url(upstream) { ".m3u8" } else { "" };
    Some(format!(
        "http://127.0.0.1:{}/s/{}/{id}{ext}",
        srv.port, srv.token
    ))
}

fn random_token() -> String {
    let bytes: [u8; 16] = rand::random();
    let mut s = String::with_capacity(32);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

fn server() -> Option<&'static ProxyServer> {
    SERVER
        .get_or_init(|| {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).ok()?;
            let port = listener.local_addr().ok()?.port();
            let token = random_token();
            let spawn_res = std::thread::Builder::new()
                .name("iptv-proxy".into())
                .spawn(move || {
                    for stream in listener.incoming().flatten() {
                        let Some(srv) = SERVER.get().and_then(Option::as_ref) else {
                            break;
                        };
                        let cur = srv.active_clients.fetch_add(1, Ordering::AcqRel);
                        if cur >= MAX_ACTIVE_CLIENTS {
                            srv.active_clients.fetch_sub(1, Ordering::AcqRel);
                            let mut s = stream;
                            let _ = s.write_all(
                                b"HTTP/1.1 503 Service Unavailable\r\nConnection: close\r\n\r\n",
                            );
                            continue;
                        }
                        if std::thread::Builder::new()
                            .name("iptv-proxy-req".into())
                            .spawn(move || {
                                struct ActiveGuard;
                                impl Drop for ActiveGuard {
                                    fn drop(&mut self) {
                                        if let Some(srv) = SERVER.get().and_then(Option::as_ref) {
                                            srv.active_clients.fetch_sub(1, Ordering::AcqRel);
                                        }
                                    }
                                }
                                let _guard = ActiveGuard;
                                handle_client(stream);
                            })
                            .is_err()
                        {
                            srv.active_clients.fetch_sub(1, Ordering::AcqRel);
                        }
                    }
                });
            if spawn_res.is_err() {
                return None;
            }
            Some(ProxyServer {
                port,
                token,
                entries: Mutex::new(HashMap::new()),
                next_id: AtomicU64::new(1),
                active_clients: AtomicUsize::new(0),
            })
        })
        .as_ref()
}

fn read_line_bounded(reader: &mut BufReader<TcpStream>, out: &mut String) -> Option<usize> {
    out.clear();
    let mut total = 0usize;
    loop {
        let buf = reader.fill_buf().ok()?;
        if buf.is_empty() {
            return Some(total);
        }
        let nl = buf.iter().position(|&b| b == b'\n');
        let take = nl.map_or(buf.len(), |i| i + 1);
        if total + take > MAX_REQUEST_LINE_BYTES {
            return None;
        }
        out.push_str(&String::from_utf8_lossy(&buf[..take]));
        reader.consume(take);
        total += take;
        if nl.is_some() {
            return Some(total);
        }
    }
}

fn proxy_agent(s: &store::Settings) -> Option<ureq::Agent> {
    let trimmed = s.proxy.trim();
    // Fail-closed: if a proxy is configured but invalid, refuse to connect directly.
    if !trimmed.is_empty() && ureq::Proxy::new(trimmed).is_err() {
        return None;
    }
    static AGENT: NetworkAgent = NetworkAgent::new();
    let timeout = Duration::from_secs(u64::from(s.stream_timeout_secs).max(3));
    Some(AGENT.get(s, |builder| {
        builder
            .http_status_as_error(false)
            .timeout_connect(Some(timeout))
            .timeout_recv_response(Some(timeout))
            .timeout_per_read(Some(Duration::from_secs(20)))
    }))
}

fn handle_client(mut client: TcpStream) {
    let _ = client.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = client.set_write_timeout(Some(Duration::from_secs(20)));
    let mut reader = BufReader::new(match client.try_clone() {
        Ok(c) => c,
        Err(_) => return,
    });
    let mut request_line = String::new();
    let Some(n) = read_line_bounded(&mut reader, &mut request_line) else {
        let _ = client.write_all(b"HTTP/1.1 414 URI Too Long\r\nConnection: close\r\n\r\n");
        return;
    };
    if n == 0 {
        return;
    }
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("");
    if method != "GET" && method != "HEAD" {
        let _ = client.write_all(b"HTTP/1.1 405 Method Not Allowed\r\nConnection: close\r\n\r\n");
        return;
    }
    // Consume bounded incoming request headers.
    let mut range_hdr: Option<String> = None;
    let mut line = String::new();
    for hdr_idx in 0..=MAX_REQUEST_HEADERS {
        if hdr_idx == MAX_REQUEST_HEADERS {
            let _ = client.write_all(
                b"HTTP/1.1 431 Request Header Fields Too Large\r\nConnection: close\r\n\r\n",
            );
            return;
        }
        let Some(read_n) = read_line_bounded(&mut reader, &mut line) else {
            let _ = client.write_all(
                b"HTTP/1.1 431 Request Header Fields Too Large\r\nConnection: close\r\n\r\n",
            );
            return;
        };
        if read_n == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((k, v)) = line.split_once(':')
            && k.trim().eq_ignore_ascii_case("range")
            && let Some(clean_r) = m3u::sanitize_header_value(v)
        {
            range_hdr = Some(clean_r);
        }
    }

    let Some(srv) = SERVER.get().and_then(Option::as_ref) else {
        return;
    };
    let rest = path.strip_prefix("/s/").unwrap_or("");
    let Some((req_tok, id_part)) = rest.split_once('/') else {
        let _ = client.write_all(b"HTTP/1.1 403 Forbidden\r\nConnection: close\r\n\r\n");
        return;
    };
    if req_tok != srv.token {
        let _ = client.write_all(b"HTTP/1.1 403 Forbidden\r\nConnection: close\r\n\r\n");
        return;
    }
    let id_str = id_part.split(['.', '?']).next().unwrap_or("");
    let Ok(id) = id_str.parse::<u64>() else {
        let _ = client.write_all(b"HTTP/1.1 404 Not Found\r\nConnection: close\r\n\r\n");
        return;
    };
    let Some((upstream, headers, origin, allow_non_public)) = srv.entries.lock().get(&id).map(|e| {
        (
            e.url.clone(),
            e.headers.clone(),
            e.origin.clone(),
            e.allow_non_public,
        )
    }) else {
        let _ = client.write_all(b"HTTP/1.1 404 Not Found\r\nConnection: close\r\n\r\n");
        return;
    };

    let s = store::settings_snapshot();
    let Some(agent) = proxy_agent(&s) else {
        let _ = client.write_all(b"HTTP/1.1 502 Bad Gateway\r\nConnection: close\r\n\r\n");
        return;
    };

    let same_origin = Url::parse(&upstream)
        .ok()
        .is_some_and(|u| origin.as_ref().is_none_or(|o| *o == Origin::from_url(&u)));

    let mut req = agent.get(&upstream);
    let ua = headers
        .user_agent
        .as_deref()
        .and_then(m3u::sanitize_header_value)
        .unwrap_or_else(|| crate::http::BROWSER_UA.to_string());
    req = req.header("User-Agent", &ua);
    if let Some(r) = headers
        .referrer
        .as_deref()
        .and_then(m3u::sanitize_header_value)
    {
        req = req.header("Referer", &r);
    }
    if let Some(o) = headers
        .origin
        .as_deref()
        .and_then(m3u::sanitize_header_value)
    {
        req = req.header("Origin", &o);
    }
    // Only send cookies and custom headers to the original stream origin.
    if same_origin {
        if let Some(c) = headers
            .cookie
            .as_deref()
            .and_then(m3u::sanitize_header_value)
        {
            req = req.header("Cookie", &c);
        }
        for (k, v) in &headers.extra {
            if m3u::is_valid_header_name(k)
                && let Some(clean_v) = m3u::sanitize_header_value(v)
            {
                req = req.header(k.trim(), &clean_v);
            }
        }
    }
    if let Some(r) = &range_hdr {
        req = req.header("Range", r);
    }

    let Ok(mut resp) = req.call() else {
        let _ = client.write_all(b"HTTP/1.1 502 Bad Gateway\r\nConnection: close\r\n\r\n");
        return;
    };
    let status = resp.status().as_u16();
    let final_url = resp.get_uri().to_string();
    let base_for_hls = if final_url.starts_with("http://") || final_url.starts_with("https://") {
        final_url.as_str()
    } else {
        upstream.as_str()
    };
    let content_type = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .and_then(m3u::sanitize_header_value)
        .unwrap_or_else(|| "application/octet-stream".to_string());
    let is_hls = content_type.to_ascii_lowercase().contains("mpegurl") || is_m3u8_url(base_for_hls);

    if is_hls && status < 400 {
        let mut body = Vec::new();
        if resp
            .body_mut()
            .with_config()
            .limit(8 * 1024 * 1024)
            .reader()
            .read_to_end(&mut body)
            .is_err()
        {
            return;
        }
        let rewritten = rewrite_hls_manifest(
            &String::from_utf8_lossy(&body),
            base_for_hls,
            &headers,
            origin.as_ref(),
            allow_non_public,
        );
        let bytes = rewritten.as_bytes();
        let hdr = format!(
            "HTTP/1.1 {status} OK\r\nContent-Type: application/vnd.apple.mpegurl\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            bytes.len()
        );
        let _ = client.write_all(hdr.as_bytes());
        if method != "HEAD" {
            let _ = client.write_all(bytes);
        }
        return;
    }

    let mut hdr = format!("HTTP/1.1 {status} OK\r\nContent-Type: {content_type}\r\n");
    if let Some(cl) = resp
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(m3u::sanitize_header_value)
    {
        hdr.push_str(&format!("Content-Length: {cl}\r\n"));
    }
    if let Some(cr) = resp
        .headers()
        .get("content-range")
        .and_then(|v| v.to_str().ok())
        .and_then(m3u::sanitize_header_value)
    {
        hdr.push_str(&format!("Content-Range: {cr}\r\n"));
    }
    if let Some(ar) = resp
        .headers()
        .get("accept-ranges")
        .and_then(|v| v.to_str().ok())
        .and_then(m3u::sanitize_header_value)
    {
        hdr.push_str(&format!("Accept-Ranges: {ar}\r\n"));
    }
    hdr.push_str("Connection: close\r\n\r\n");
    if client.write_all(hdr.as_bytes()).is_err() || method == "HEAD" {
        return;
    }
    let mut body_reader = resp.body_mut().with_config().limit(u64::MAX).reader();
    let mut buf = [0u8; 64 * 1024];
    loop {
        match body_reader.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if client.write_all(&buf[..n]).is_err() {
                    break;
                }
            }
        }
    }
}

fn rewrite_hls_manifest(
    manifest: &str,
    base_url: &str,
    headers: &StreamHeaders,
    origin: Option<&Origin>,
    allow_non_public: bool,
) -> String {
    let base = Url::parse(base_url).ok();
    let proxy_target = |abs: &str| -> Option<String> {
        let parsed = Url::parse(abs).ok()?;
        if !matches!(parsed.scheme(), "http" | "https") || !parsed.has_host() {
            return None;
        }
        // Prevent HLS manifests from pivoting a public stream onto loopback/LAN/metadata endpoints.
        if !allow_non_public && !is_safe_public_http_url(abs) {
            return None;
        }
        register_url(abs, headers, origin.cloned(), allow_non_public)
    };

    let mut out = String::with_capacity(manifest.len() + 256);
    for line in manifest.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            out.push('\n');
            continue;
        }
        if trimmed.starts_with('#') {
            // Rewrite URI="..." inside EXT-X-KEY / EXT-X-MAP / EXT-X-MEDIA tags.
            if let Some((prefix, rest)) = trimmed.split_once("URI=\"")
                && let Some((uri, suffix)) = rest.split_once('"')
            {
                let abs = resolve_rel(base.as_ref(), uri);
                if let Some(proxied) = proxy_target(&abs) {
                    out.push_str(prefix);
                    out.push_str("URI=\"");
                    out.push_str(&proxied);
                    out.push('"');
                    out.push_str(suffix);
                    out.push('\n');
                }
                continue;
            }
            out.push_str(trimmed);
            out.push('\n');
        } else {
            let abs = resolve_rel(base.as_ref(), trimmed);
            if let Some(proxied) = proxy_target(&abs) {
                out.push_str(&proxied);
                out.push('\n');
            }
        }
    }
    out
}

fn resolve_rel(base: Option<&Url>, rel: &str) -> String {
    if rel
        .get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case("http://"))
        || rel
            .get(..8)
            .is_some_and(|p| p.eq_ignore_ascii_case("https://"))
    {
        return rel.to_string();
    }
    base.and_then(|b| b.join(rel).ok())
        .map(String::from)
        .unwrap_or_else(|| rel.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_socks_proxy_schemes() {
        assert!(needs_socks_bridge("socks5://127.0.0.1:1080"));
        assert!(needs_socks_bridge("socks5h://127.0.0.1:9050"));
        assert!(!needs_socks_bridge("http://127.0.0.1:8080"));
        assert!(!needs_socks_bridge(""));
    }
}
