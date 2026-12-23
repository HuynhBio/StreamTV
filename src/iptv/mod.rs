//! IPTV data layer: M3U/M3U8/TXT parser, `TVSources` mirror aggregation, SQLite storage, EPG, health check, recording, catch-up, Xtream, backup, loader, and AceStream bridge.
pub mod acestream;
pub mod backup;
pub mod catchup;
pub mod epg;
pub mod health;
pub mod iptvorg;
pub mod loader;
pub mod m3u;
pub mod merge;
pub mod record;
pub mod store;
pub mod xtream;

