//! Lightweight local HTTP proxy bridge for `libmpv` when SOCKS5 proxy routing is configured.
//!
//! `libmpv` natively speaks HTTP proxies (`http-proxy`), but not SOCKS5. When the user configures
//! a `socks5://` / `socks4://` proxy, this local loopback server bridges HTTP GET requests
//! through `ureq` (which has native SOCKS proxy + IPv4-only support) and streams bytes directly
//! to `libmpv` while rewriting relative HLS playlist URLs to stay on the proxy.

use crate::player::controller::StreamHeaders;
use crate::store;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

struct Entry {
    url: String,
    headers: StreamHeaders,
}

struct ProxyServer {
    port: u16,
    entries: Mutex<HashMap<u64, Entry>>,
    next_id: AtomicU64,
}

static SERVER: OnceLock<ProxyServer> = OnceLock::new();

/// Returns whether a configured proxy requires local HTTP bridging for `libmpv`.
pub fn needs_socks_bridge(proxy: &str) -> bool {
    let p = proxy.trim().to_ascii_lowercase();
    p.starts_with("socks4://") || p.starts_with("socks5://") || p.starts_with("socks5h://")
}

/// Registers an upstream HTTP(S) stream on the local proxy and returns a `http://127.0.0.1:<port>/s/<id>` URL.
pub fn local_url(upstream: &str, headers: &StreamHeaders) -> Option<String> {
    let srv = server()?;
    let id = srv.next_id.fetch_add(1, Ordering::Relaxed);
    {
        let mut map = srv.entries.lock();
        // Keep the registry bounded across long zapping sessions.
        if map.len() > 256 {
            let min_keep = id.saturating_sub(128);
            map.retain(|&k, _| k >= min_keep);
        }
        map.insert(
            id,
            Entry {
                url: upstream.to_string(),
                headers: headers.clone(),
            },
        );
    }
    let ext = if upstream.to_ascii_lowercase().contains(".m3u8") {
        ".m3u8"
    } else {
        ""
    };
    Some(format!("http://127.0.0.1:{}/s/{id}{ext}", srv.port))
}

fn server() -> Option<&'static ProxyServer> {
    if let Some(s) = SERVER.get() {
        return Some(s);
    }
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).ok()?;
    let port = listener.local_addr().ok()?.port();
    let srv = SERVER.get_or_init(|| ProxyServer {
        port,
        entries: Mutex::new(HashMap::new()),
        next_id: AtomicU64::new(1),
    });
    std::thread::Builder::new()
        .name("iptv-proxy".into())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                std::thread::spawn(move || handle_client(stream));
            }
        })
        .ok()?;
    Some(srv)
}

fn handle_client(mut client: TcpStream) {
    let _ = client.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = client.set_write_timeout(Some(Duration::from_secs(20)));
    let mut reader = BufReader::new(match client.try_clone() {
        Ok(c) => c,
        Err(_) => return,
    });
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
        return;
    }
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("");
    if method != "GET" && method != "HEAD" {
        let _ = client.write_all(b"HTTP/1.1 405 Method Not Allowed\r\nConnection: close\r\n\r\n");
        return;
    }
    // Consume incoming request headers.
    let mut range_hdr: Option<String> = None;
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((k, v)) = line.split_once(':')
            && k.trim().eq_ignore_ascii_case("range")
        {
            range_hdr = Some(v.trim().to_string());
        }
    }

    let Some(srv) = SERVER.get() else { return };
    let id_str = path
        .strip_prefix("/s/")
        .map(|s| s.split(['.', '?']).next().unwrap_or(""))
        .unwrap_or("");
    let Ok(id) = id_str.parse::<u64>() else {
        let _ = client.write_all(b"HTTP/1.1 404 Not Found\r\nConnection: close\r\n\r\n");
        return;
    };
    let Some((upstream, headers)) = srv
        .entries
        .lock()
        .get(&id)
        .map(|e| (e.url.clone(), e.headers.clone()))
    else {
        let _ = client.write_all(b"HTTP/1.1 404 Not Found\r\nConnection: close\r\n\r\n");
        return;
    };

    let s = store::settings_snapshot();
    let mut builder = ureq::Agent::config_builder()
        .ip_family(crate::http::ip_family(&s))
        .http_status_as_error(false)
        .timeout_connect(Some(Duration::from_secs(u64::from(s.stream_timeout_secs))))
        .timeout_recv_response(Some(Duration::from_secs(u64::from(s.stream_timeout_secs))))
        .timeout_per_read(Some(Duration::from_secs(20)));
    if !s.proxy.trim().is_empty()
        && let Ok(proxy) = ureq::Proxy::new(&s.proxy)
    {
        builder = builder.proxy(Some(proxy));
    }
    let agent = builder.build().new_agent();

    let mut req = agent.get(&upstream);
    let ua = headers
        .user_agent
        .as_deref()
        .unwrap_or(crate::http::BROWSER_UA);
    req = req.header("User-Agent", ua);
    if let Some(r) = &headers.referrer {
        req = req.header("Referer", r);
    }
    if let Some(o) = &headers.origin {
        req = req.header("Origin", o);
    }
    if let Some(c) = &headers.cookie {
        req = req.header("Cookie", c);
    }
    for (k, v) in &headers.extra {
        req = req.header(k.as_str(), v.as_str());
    }
    if let Some(r) = &range_hdr {
        req = req.header("Range", r);
    }

    let Ok(mut resp) = req.call() else {
        let _ = client.write_all(b"HTTP/1.1 502 Bad Gateway\r\nConnection: close\r\n\r\n");
        return;
    };
    let status = resp.status().as_u16();
    let content_type = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/octet-stream")
        .to_string();
    let is_hls = content_type.to_ascii_lowercase().contains("mpegurl")
        || upstream.to_ascii_lowercase().contains(".m3u8");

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
        let rewritten = rewrite_hls_manifest(&String::from_utf8_lossy(&body), &upstream, &headers);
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
    {
        hdr.push_str(&format!("Content-Length: {cl}\r\n"));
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

fn rewrite_hls_manifest(manifest: &str, base_url: &str, headers: &StreamHeaders) -> String {
    let base = url::Url::parse(base_url).ok();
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
                let proxied = local_url(&abs, headers).unwrap_or(abs);
                out.push_str(prefix);
                out.push_str("URI=\"");
                out.push_str(&proxied);
                out.push('"');
                out.push_str(suffix);
                out.push('\n');
                continue;
            }
            out.push_str(trimmed);
            out.push('\n');
        } else {
            let abs = resolve_rel(base.as_ref(), trimmed);
            let proxied = local_url(&abs, headers).unwrap_or(abs);
            out.push_str(&proxied);
            out.push('\n');
        }
    }
    out
}

fn resolve_rel(base: Option<&url::Url>, rel: &str) -> String {
    if rel.starts_with("http://") || rel.starts_with("https://") {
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
