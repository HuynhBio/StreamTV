//! Lightweight HTTP client built on `ureq` with proxy, IPv4-only, SSRF guard, and URL redaction.
use anyhow::{Context, Result, anyhow};
use parking_lot::Mutex;
use std::io::Read;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::time::Duration;
use ureq::config::{ConfigBuilder, IpFamily};
use ureq::typestate::AgentScope;
use url::{Host, Url};

pub const BROWSER_UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36";

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_MAX_BYTES: u64 = 64 * 1024 * 1024;
const MAX_REDIRECTS: usize = 5;

pub(crate) struct NetworkAgent(Mutex<Vec<CachedAgent>>);

struct CachedAgent {
    family: IpFamily,
    proxy: String,
    agent: ureq::Agent,
}

pub(crate) fn agent_config_builder() -> ConfigBuilder<AgentScope> {
    ureq::Agent::config_builder().tls_config(
        ureq::tls::TlsConfig::builder()
            .provider(ureq::tls::TlsProvider::NativeTls)
            .root_certs(ureq::tls::RootCerts::PlatformVerifier)
            .build(),
    )
}

pub fn ip_family(settings: &crate::store::Settings) -> IpFamily {
    if settings.ipv4_only {
        IpFamily::Ipv4Only
    } else {
        IpFamily::Any
    }
}

impl NetworkAgent {
    pub(crate) const fn new() -> Self {
        Self(Mutex::new(Vec::new()))
    }

    pub(crate) fn get(
        &self,
        settings: &crate::store::Settings,
        configure: impl FnOnce(ConfigBuilder<AgentScope>) -> ConfigBuilder<AgentScope>,
    ) -> ureq::Agent {
        let family = ip_family(settings);
        let proxy_trimmed = settings.proxy.trim();
        let mut cached = self.0.lock();
        cached.retain(|c| c.proxy == proxy_trimmed);
        if let Some(current) = cached.iter().find(|c| c.family == family) {
            return current.agent.clone();
        }
        let mut builder = configure(agent_config_builder()).ip_family(family);
        if !proxy_trimmed.is_empty()
            && let Ok(proxy) = ureq::Proxy::new(proxy_trimmed)
        {
            builder = builder.proxy(Some(proxy));
        }
        let agent = builder.build().new_agent();
        cached.push(CachedAgent {
            family,
            proxy: proxy_trimmed.to_string(),
            agent: agent.clone(),
        });
        agent
    }
}

fn agent() -> ureq::Agent {
    static AGENT: NetworkAgent = NetworkAgent::new();
    AGENT.get(&crate::store::settings_snapshot(), |builder| {
        builder
            .timeout_global(Some(REQUEST_TIMEOUT))
            .http_status_as_error(false)
            .max_redirects(0)
            .user_agent(BROWSER_UA)
    })
}

fn is_forbidden_v4(ip: Ipv4Addr, block_private: bool) -> bool {
    ip.is_loopback()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_broadcast()
        || ip.is_multicast()
        || ip.is_documentation()
        || ip.octets()[0] == 0
        || (block_private && ip.is_private())
        // CGNAT 100.64.0.0/10
        || (block_private && ip.octets()[0] == 100 && (ip.octets()[1] & 0b1100_0000) == 64)
}

fn is_forbidden_v6(ip: Ipv6Addr, block_private: bool) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_forbidden_v4(v4, block_private);
    }
    let seg0 = ip.segments()[0];
    let is_link_local = (seg0 & 0xffc0) == 0xfe80;
    let is_unique_local = (seg0 & 0xfe00) == 0xfc00;
    ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_multicast()
        || is_link_local
        || (block_private && is_unique_local)
}

fn is_forbidden_host(host: &Host<&str>, block_private: bool) -> bool {
    match host {
        Host::Ipv4(ip) => is_forbidden_v4(*ip, block_private),
        Host::Ipv6(ip) => is_forbidden_v6(*ip, block_private),
        Host::Domain(dom) => {
            let d = dom.trim_end_matches('.').to_ascii_lowercase();
            if d.is_empty()
                || d == "localhost"
                || d.ends_with(".localhost")
                || d == "ip6-localhost"
                || d == "ip6-loopback"
                || d == "metadata.google.internal"
                || d == "metadata"
            {
                return true;
            }
            if block_private
                && (d.ends_with(".local")
                    || d.ends_with(".internal")
                    || d.ends_with(".home.arpa"))
            {
                return true;
            }
            if let Ok(ip) = d.parse::<IpAddr>() {
                return match ip {
                    IpAddr::V4(v4) => is_forbidden_v4(v4, block_private),
                    IpAddr::V6(v6) => is_forbidden_v6(v6, block_private),
                };
            }
            false
        }
    }
}

/// Returns `true` if `raw` is an HTTP(S) URL with a non-loopback, non-link-local/metadata host.
/// Allows LAN RFC1918 addresses so users can still reach self-hosted LAN playlists/EPG servers.
pub fn is_non_loopback_http_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return false;
    }
    let Ok(u) = Url::parse(trimmed) else {
        return false;
    };
    matches!(u.scheme(), "http" | "https")
        && u.host().is_some_and(|h| !is_forbidden_host(&h, false))
}

/// Returns `true` if `raw` is an HTTP(S) URL targeting a public host (blocks loopback,
/// link-local/cloud metadata, unspecified, RFC1918 LAN private ranges, `.local`, `.internal`).
/// Used for untrusted `tvg-logo` URLs, `UreqHttp`, and redirects originating from public URLs.
pub fn is_safe_public_http_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return false;
    }
    let Ok(u) = Url::parse(trimmed) else {
        return false;
    };
    matches!(u.scheme(), "http" | "https")
        && u.host().is_some_and(|h| !is_forbidden_host(&h, true))
}

/// Masks sensitive credentials (`userinfo` password and sensitive query params such as
/// `password`, `token`, `key`, `auth`, `secret`) before logging or displaying URLs in UI/DB.
pub fn redact_url(raw: &str) -> String {
    let trimmed = raw.trim();
    let Ok(mut u) = Url::parse(trimmed) else {
        return trimmed.to_string();
    };
    if u.password().is_some() {
        let _ = u.set_password(Some("***"));
    }
    if u.query().is_some() {
        let pairs: Vec<(String, String)> = u
            .query_pairs()
            .map(|(k, v)| {
                let kl = k.to_ascii_lowercase();
                let sensitive = matches!(
                    kl.as_str(),
                    "password"
                        | "pass"
                        | "pwd"
                        | "token"
                        | "access_token"
                        | "key"
                        | "api_key"
                        | "apikey"
                        | "auth"
                        | "secret"
                        | "sig"
                        | "signature"
                );
                if sensitive {
                    (k.into_owned(), "***".to_string())
                } else {
                    (k.into_owned(), v.into_owned())
                }
            })
            .collect();
        u.query_pairs_mut().clear().extend_pairs(pairs);
    }
    u.to_string()
}

pub fn get_bytes(url: &str, headers: &[(&str, &str)]) -> Result<Vec<u8>> {
    get_bytes_limited(url, headers, DEFAULT_MAX_BYTES)
}

/// Downloads an untrusted image (`tvg-logo` etc.) enforcing public-host SSRF protection and `max_bytes`.
pub fn get_image_bytes(url: &str, max_bytes: u64) -> Result<Vec<u8>> {
    if !is_safe_public_http_url(url) {
        return Err(anyhow!(
            "blocked non-public image URL: {}",
            redact_url(url)
        ));
    }
    get_bytes_inner(url, &[], max_bytes, true)
}

pub fn get_bytes_limited(url: &str, headers: &[(&str, &str)], max_bytes: u64) -> Result<Vec<u8>> {
    let initial_public = is_safe_public_http_url(url);
    get_bytes_inner(url, headers, max_bytes, initial_public)
}

fn get_bytes_inner(
    url: &str,
    headers: &[(&str, &str)],
    max_bytes: u64,
    enforce_public: bool,
) -> Result<Vec<u8>> {
    let trimmed = url.trim();
    if trimmed.is_empty() || trimmed.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(anyhow!("invalid HTTP URL"));
    }
    let mut current = Url::parse(trimmed).with_context(|| format!("invalid URL {}", redact_url(trimmed)))?;
    if !matches!(current.scheme(), "http" | "https") || !current.has_host() {
        return Err(anyhow!("unsupported URL scheme: {}", current.scheme()));
    }
    if enforce_public && current.host().is_none_or(|h| is_forbidden_host(&h, true)) {
        return Err(anyhow!("blocked restricted host: {}", redact_url(current.as_str())));
    }

    let initial_origin = (
        current.scheme().to_string(),
        current.host_str().unwrap_or_default().to_ascii_lowercase(),
        current.port_or_known_default(),
    );

    let client = agent();
    for hop in 0..=MAX_REDIRECTS {
        let same_origin = (
            current.scheme(),
            current.host_str().unwrap_or_default().to_ascii_lowercase(),
            current.port_or_known_default(),
        ) == (
            initial_origin.0.as_str(),
            initial_origin.1.clone(),
            initial_origin.2,
        );

        let mut req = client.get(current.as_str());
        for (k, v) in headers {
            let kl = k.to_ascii_lowercase();
            // Do not leak sensitive credentials across redirect origins.
            if !same_origin && matches!(kl.as_str(), "cookie" | "authorization" | "proxy-authorization") {
                continue;
            }
            req = req.header(*k, *v);
        }

        let mut resp = req
            .call()
            .with_context(|| format!("GET {}", redact_url(current.as_str())))?;
        let status = resp.status().as_u16();

        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            if hop == MAX_REDIRECTS {
                return Err(anyhow!("too many redirects for {}", redact_url(url)));
            }
            let Some(loc) = resp.headers().get("location").and_then(|v| v.to_str().ok()) else {
                return Err(anyhow!("HTTP {status} redirect without Location for {}", redact_url(current.as_str())));
            };
            let next = current
                .join(loc.trim())
                .with_context(|| format!("invalid redirect target from {}", redact_url(current.as_str())))?;
            if !matches!(next.scheme(), "http" | "https") || !next.has_host() {
                return Err(anyhow!("blocked redirect to scheme {}", next.scheme()));
            }
            if enforce_public && next.host().is_none_or(|h| is_forbidden_host(&h, true)) {
                return Err(anyhow!(
                    "blocked redirect to restricted host: {}",
                    redact_url(next.as_str())
                ));
            }
            current = next;
            continue;
        }

        if status >= 400 {
            return Err(anyhow!("HTTP {status} for {}", redact_url(current.as_str())));
        }

        let mut buf = Vec::new();
        let cap = max_bytes.saturating_add(1);
        resp.body_mut()
            .with_config()
            .limit(cap)
            .reader()
            .take(cap)
            .read_to_end(&mut buf)?;
        if buf.len() as u64 > max_bytes {
            return Err(anyhow!(
                "response exceeded {max_bytes} byte limit for {}",
                redact_url(current.as_str())
            ));
        }
        return Ok(buf);
    }

    Err(anyhow!("too many redirects for {}", redact_url(url)))
}

#[allow(dead_code)]
pub fn get_text(url: &str) -> Result<String> {
    Ok(String::from_utf8_lossy(&get_bytes(url, &[])?).into_owned())
}

#[cfg(test)]
mod tests {
    use super::{IpFamily, NetworkAgent};
    use crate::store::Settings;

    #[test]
    fn switches_ip_family_when_settings_change() {
        let cache = NetworkAgent::new();
        let mut settings = Settings {
            ipv4_only: true,
            ..Settings::default()
        };
        let initial = cache.get(&settings, |b| b);
        assert_eq!(initial.config().ip_family(), IpFamily::Ipv4Only);

        settings.ipv4_only = false;
        let updated = cache.get(&settings, |b| b);
        assert_eq!(updated.config().ip_family(), IpFamily::Any);
    }

    #[test]
    fn redacts_sensitive_credentials_in_urls() {
        let raw = "http://user:s3cr3t@iptv.ex:8080/get.php?username=alice&password=my_pass&type=m3u&token=abc123";
        let red = super::redact_url(raw);
        assert!(!red.contains("s3cr3t"));
        assert!(!red.contains("my_pass"));
        assert!(!red.contains("abc123"));
        assert!(red.contains("username=alice"));
        assert!(red.contains("type=m3u"));
    }

    #[test]
    fn blocks_ssrf_targets_for_public_and_non_loopback_urls() {
        assert!(!super::is_safe_public_http_url("http://127.0.0.1:6878/ace/getstream"));
        assert!(!super::is_safe_public_http_url("http://localhost:8080/x"));
        assert!(!super::is_safe_public_http_url("http://169.254.169.254/latest/meta-data/"));
        assert!(!super::is_safe_public_http_url("http://192.168.1.1/logo.png"));
        assert!(!super::is_safe_public_http_url("http://[::1]/x"));
        assert!(!super::is_safe_public_http_url("http://[::ffff:127.0.0.1]/x"));
        assert!(super::is_safe_public_http_url("https://i.imgur.com/nfkmvAY.png"));

        assert!(!super::is_non_loopback_http_url("http://127.0.0.1:6878/epg.xml"));
        assert!(!super::is_non_loopback_http_url("http://169.254.169.254/epg.xml"));
        assert!(super::is_non_loopback_http_url("http://192.168.1.10/epg.xml"));
    }
}

