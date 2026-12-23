//! Lightweight HTTP client built on `ureq` with proxy and IPv4-only support.
use anyhow::{Context, Result, anyhow};
use parking_lot::Mutex;
use std::io::Read;
use std::time::Duration;
use ureq::config::{ConfigBuilder, IpFamily};
use ureq::typestate::AgentScope;

pub const BROWSER_UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36";

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_MAX_BYTES: u64 = 64 * 1024 * 1024;

pub(crate) struct NetworkAgent(Mutex<Vec<CachedAgent>>);

struct CachedAgent {
    family: IpFamily,
    proxy: String,
    agent: ureq::Agent,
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
        let mut cached = self.0.lock();
        cached.retain(|c| c.proxy == settings.proxy);
        if let Some(current) = cached.iter().find(|c| c.family == family) {
            return current.agent.clone();
        }
        let mut builder = configure(ureq::Agent::config_builder()).ip_family(family);
        if !settings.proxy.trim().is_empty()
            && let Ok(proxy) = ureq::Proxy::new(&settings.proxy)
        {
            builder = builder.proxy(Some(proxy));
        }
        let agent = builder.build().new_agent();
        cached.push(CachedAgent {
            family,
            proxy: settings.proxy.clone(),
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
            .user_agent(BROWSER_UA)
    })
}

pub fn get_bytes(url: &str, headers: &[(&str, &str)]) -> Result<Vec<u8>> {
    get_bytes_limited(url, headers, DEFAULT_MAX_BYTES)
}

pub fn get_bytes_limited(url: &str, headers: &[(&str, &str)], max_bytes: u64) -> Result<Vec<u8>> {
    let mut req = agent().get(url);
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let mut resp = req.call().with_context(|| format!("GET {url}"))?;
    let status = resp.status().as_u16();
    let mut buf = Vec::new();
    resp.body_mut()
        .with_config()
        .limit(max_bytes)
        .reader()
        .read_to_end(&mut buf)?;
    if status >= 400 {
        return Err(anyhow!("HTTP {status} for {url}"));
    }
    Ok(buf)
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
}

