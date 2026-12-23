//! IPTV data layer: M3U/M3U8/TXT parser, `TVSources` mirror aggregation, SQLite storage, EPG, health check, loader, and AceStream bridge.
pub mod acestream;
pub mod epg;
pub mod health;
pub mod loader;
pub mod m3u;
pub mod merge;
pub mod store;

