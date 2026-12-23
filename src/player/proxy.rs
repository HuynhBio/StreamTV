//! Local HTTP proxy helper (scaffolded for Phase 2 SOCKS5 / advanced header bridging).

/// Returns whether a configured proxy requires local HTTP bridging for libmpv
/// (libmpv supports HTTP proxies directly; SOCKS5 proxies can be bridged here in Phase 2).
#[allow(dead_code)]
pub fn needs_socks_bridge(proxy: &str) -> bool {
    let p = proxy.trim().to_ascii_lowercase();
    p.starts_with("socks4://") || p.starts_with("socks5://") || p.starts_with("socks5h://")
}

