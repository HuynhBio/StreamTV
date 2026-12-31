//! Lightweight performance counters (enabled with `STREAMTV_PERF=1`), printed every 2 s.
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Instant;

pub static MPV_FRAMES: AtomicU64 = AtomicU64::new(0);
pub static MPV_RENDER_US: AtomicU64 = AtomicU64::new(0);
pub static UI_FRAMES: AtomicU64 = AtomicU64::new(0);
pub static UI_HANDLE_US: AtomicU64 = AtomicU64::new(0);
pub static VIEW_RENDERS: AtomicU64 = AtomicU64::new(0);
pub static APP_RENDERS: AtomicU64 = AtomicU64::new(0);
static ON: AtomicBool = AtomicBool::new(false);
static START: OnceLock<Instant> = OnceLock::new();
#[cfg_attr(not(test), expect(dead_code, reason = "wired into player switch path in later task"))]
static SWITCH_START_NS: AtomicU64 = AtomicU64::new(0);

pub fn on() -> bool {
    ON.load(Ordering::Relaxed)
}

pub fn add(c: &AtomicU64, v: u64) {
    if on() {
        c.fetch_add(v, Ordering::Relaxed);
    }
}

#[cfg_attr(not(test), expect(dead_code, reason = "wired into player switch path in later task"))]
fn monotonic_nanos() -> u64 {
    let start = START.get_or_init(Instant::now);
    u64::try_from(start.elapsed().as_nanos())
        .unwrap_or(u64::MAX)
        .max(1)
}

/// Records the start timestamp of a channel switch for latency measurement.
#[cfg_attr(not(test), expect(dead_code, reason = "wired into player switch path in later task"))]
pub fn record_channel_switch_start() {
    SWITCH_START_NS.store(monotonic_nanos(), Ordering::Relaxed);
}

/// Completes the active channel-switch measurement and returns elapsed milliseconds.
#[cfg_attr(not(test), expect(dead_code, reason = "wired into player switch path in later task"))]
pub fn finish_channel_switch_ms() -> Option<f64> {
    let start_ns = SWITCH_START_NS.swap(0, Ordering::Relaxed);
    if start_ns == 0 {
        return None;
    }
    let elapsed_ns = monotonic_nanos().saturating_sub(start_ns);
    Some(elapsed_ns as f64 / 1_000_000.0)
}

/// Returns the current process resident set size (working set) in bytes, or `0` on failure.
#[cfg(windows)]
pub fn current_rss_bytes() -> u64 {
    #[repr(C)]
    struct ProcessMemoryCounters {
        cb: u32,
        page_fault_count: u32,
        peak_working_set_size: usize,
        working_set_size: usize,
        quota_peak_paged_pool_usage: usize,
        quota_paged_pool_usage: usize,
        quota_peak_non_paged_pool_usage: usize,
        quota_non_paged_pool_usage: usize,
        pagefile_usage: usize,
        peak_pagefile_usage: usize,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        unsafe fn GetCurrentProcess() -> *mut core::ffi::c_void;
        unsafe fn K32GetProcessMemoryInfo(
            process: *mut core::ffi::c_void,
            ppsmem_counters: *mut ProcessMemoryCounters,
            cb: u32,
        ) -> i32;
    }

    let cb = std::mem::size_of::<ProcessMemoryCounters>() as u32;
    let mut pmc = ProcessMemoryCounters {
        cb,
        page_fault_count: 0,
        peak_working_set_size: 0,
        working_set_size: 0,
        quota_peak_paged_pool_usage: 0,
        quota_paged_pool_usage: 0,
        quota_peak_non_paged_pool_usage: 0,
        quota_non_paged_pool_usage: 0,
        pagefile_usage: 0,
        peak_pagefile_usage: 0,
    };
    // SAFETY: `GetCurrentProcess` returns the pseudo-handle for the current process,
    // `pmc` is a stack-allocated `ProcessMemoryCounters` with `cb == size_of::<ProcessMemoryCounters>()`,
    // and `K32GetProcessMemoryInfo` writes at most `cb` bytes into `pmc`.
    let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc, cb) };
    if ok != 0 {
        pmc.working_set_size as u64
    } else {
        0
    }
}

/// Returns the current process resident set size in bytes, or `0` on failure.
#[cfg(target_os = "linux")]
pub fn current_rss_bytes() -> u64 {
    unsafe extern "C" {
        unsafe fn getpagesize() -> core::ffi::c_int;
    }

    // SAFETY: `getpagesize` is a thread-safe libc query taking no pointers or mutable state.
    let raw_page_size = unsafe { getpagesize() };
    let page_size = if raw_page_size > 0 {
        raw_page_size as u64
    } else {
        4096
    };
    let Ok(statm) = std::fs::read_to_string("/proc/self/statm") else {
        return 0;
    };
    parse_proc_statm_rss(&statm, page_size)
}

/// Returns the current process resident set size in bytes, or `0` on unsupported platforms.
#[cfg(not(any(windows, target_os = "linux")))]
pub fn current_rss_bytes() -> u64 {
    0
}

#[cfg(any(target_os = "linux", test))]
fn parse_proc_statm_rss(statm: &str, page_size: u64) -> u64 {
    statm
        .split_whitespace()
        .nth(1)
        .and_then(|pages| pages.parse::<u64>().ok())
        .map_or(0, |pages| pages.saturating_mul(page_size))
}

pub fn init() {
    if std::env::var_os("STREAMTV_PERF").is_some() {
        ON.store(true, Ordering::Relaxed);
        START.get_or_init(Instant::now);
        std::thread::spawn(|| loop {
            std::thread::sleep(std::time::Duration::from_secs(2));
            let t = |c: &AtomicU64| c.swap(0, Ordering::Relaxed);
            let (mf, mr, uf, uh, vr, ar) = (
                t(&MPV_FRAMES),
                t(&MPV_RENDER_US),
                t(&UI_FRAMES),
                t(&UI_HANDLE_US),
                t(&VIEW_RENDERS),
                t(&APP_RENDERS),
            );
            let rss_mib = current_rss_bytes() as f64 / (1024.0 * 1024.0);
            eprintln!(
                "[perf] mpv {:.1} fps ({:.2} ms/render) | ui frames {:.1}/s ({:.2} ms/handle) | player renders {:.1}/s | app renders {:.1}/s | rss {:.1} MiB",
                mf as f64 / 2.0,
                if mf > 0 { mr as f64 / mf as f64 / 1000.0 } else { 0.0 },
                uf as f64 / 2.0,
                if uf > 0 { uh as f64 / uf as f64 / 1000.0 } else { 0.0 },
                vr as f64 / 2.0,
                ar as f64 / 2.0,
                rss_mib,
            );
        });
    }
}

/// Startup timeline (with `STREAMTV_PERF` set): milliseconds since launch at each step.
pub fn mark(what: &str) {
    static T0: OnceLock<Instant> = OnceLock::new();
    let t0 = *T0.get_or_init(Instant::now);
    if std::env::var_os("STREAMTV_PERF").is_some() {
        eprintln!("[startup] {:>6.1} ms  {what}", t0.elapsed().as_secs_f64() * 1000.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn current_rss_bytes_reports_nonzero_process_memory() {
        assert!(current_rss_bytes() > 0);
    }

    #[test]
    fn channel_switch_timer_measures_elapsed_ms() {
        record_channel_switch_start();
        std::thread::sleep(std::time::Duration::from_millis(5));
        let elapsed = finish_channel_switch_ms();
        assert!(elapsed.is_some_and(|ms| ms >= 4.0));
        assert!(finish_channel_switch_ms().is_none());
    }

    #[test]
    fn parse_proc_statm_rss_extracts_resident_bytes() {
        assert_eq!(parse_proc_statm_rss("10240 2500 800 100 0 500 0\n", 4096), 2500 * 4096);
        assert_eq!(parse_proc_statm_rss("", 4096), 0);
        assert_eq!(parse_proc_statm_rss("10240 invalid", 4096), 0);
    }
}

