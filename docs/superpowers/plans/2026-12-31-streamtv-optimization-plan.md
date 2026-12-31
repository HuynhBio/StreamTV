# StreamTV Optimization Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Optimize StreamTV on Windows and Linux with 100% feature parity to achieve `< 10 MB` uncompressed binary and `< 10 MB` offline-ready installer/package (no UPX), `≥ 2×` faster startup/zapping/search/EPG import, and `≥ 80%` reduction in RAM and CPU usage.

**Architecture:** We first establish a reproducible benchmark harness (`PERF.md`) so every optimization is measured and verified. We then eliminate the largest CPU/RAM bottlenecks (software-rendered 60 fps video copies, 192 MiB default Timeshift RAM buffer, 32 MiB oversized logo cache, full-file XMLTV gunzip, JSON-serialized SQLite catalog rebuilds, per-pixel mouse-move OSD repaints), followed by removing `gpui-kit` bloat in favor of direct `gpui-pre` + minimal local `TextInput`/`Scrollbar`/SVG assets and a minimal IPTV `libmpv-2.dll` packaging pipeline.

**Tech Stack:** Rust 2024, `gpui-pre` (vendored DirectX11 on Windows, WGPU Wayland/X11 on Linux), `libmpv` dynamic FFI (`D3D11`/`VAAPI`/`NVDEC`), `rusqlite` (bundled SQLite WAL), `quick-xml`, `flate2`, `mimalloc`, Inno Setup (`lzma2/ultra64`), `dpkg-deb`, `appimagetool`.

**Spec:** `docs/superpowers/specs/2026-12-31-streamtv-optimization-design.md`

## Global Constraints

- Support Windows (x86_64) and Linux (Wayland & X11, x86_64) with full parity.
- Preserve 100% of existing features (4 UI Presets, 4-layer opacity & 10-slot Theme Studio, Command Palette, PiP, Miniplayer, Preview window, M3U/Xtream/IPTV-Org/AceStream/UDPxy/SOCKS5, XMLTV EPG, Catch-up, Recording, Timeshift, Health Check, SMTC/MPRIS, Tray, Backup/Restore, Portable mode, VI/EN i18n).
- Uncompressed executable `streamtv.exe` (Windows) and `streamtv` (Linux) must be `< 10 MB` (target `6–8 MB`).
- Offline-ready Windows `Setup.exe` (`lzma2/ultra64`), Portable `.7z`, and Linux `.deb` must be `< 10 MB` (target `6.5–8.5 MB`) with **no UPX**.
- Speed must improve `≥ 2×` over measured baseline across startup, channel switching, catalog search, and EPG import.
- Steady-state playback RAM and CPU usage must drop `≥ 80%` (use `≤ 20%` of baseline).
- Keep all security guards intact (SSRF/CRLF filtering, atomic file writes, self-healing SQLite).
- Record every experiment (kept or reverted) with before/after measurements in `PERF.md`.

## Review Focus

- **GPU surface init failure (headless / RDP / software adapter / unsupported driver):** Must transparently fall back to `"sw"` render context with zero crash or black screen — pinned by `test_surface_fallback_to_sw_on_init_error` in Task 3.
- **Multi-window video handoff (Main ↔ PiP ↔ Miniplayer ↔ Preview):** Switching modes must cleanly reparent/destroy native child surfaces without orphan HWNDs/subsurfaces or broken OSD mouse/scroll/double-click interactions — pinned by `test_surface_reparent_and_lifecycle` in Task 3 and `test_hidden_window_suspends_and_resumes_video` in Task 4.
- **Truncated, corrupt, or > 128 MiB uncompressed `.xml.gz` EPG payloads:** Streaming EPG parser must reject > 128 MiB payloads early and roll back SQLite transactions cleanly without partial writes or OOM — pinned by `test_streaming_xmltv_enforces_size_limit_and_rollback` in Task 6.
- **Backward-compatible upgrade from v0.1.0 `streamtv.db`:** Schema migration must preserve all `channel_state` (`LastPlay`, favorites, custom names/numbers/groups, health status) and existing `source_entries` — pinned by `test_v010_db_migration_preserves_user_state` in Task 7.
- **Vietnamese UTF-8 IME input & global shortcut isolation in custom `TextInput`:** Multi-byte UTF-8 cursor movement, deletion, selection, clipboard copy/paste, and Enter/Escape must work cleanly without intercepting global 0-9 channel zapping when unfocused — pinned by `test_text_input_vietnamese_utf8_editing` in Task 9.

---

### Task 1: Baseline Telemetry & Automated Benchmark Harness

**Files:**
- Modify: `src/perf.rs`
- Create: `scripts/bench-perf.ps1`
- Create: `scripts/bench-perf.sh`
- Create: `PERF.md`

**Interfaces:**
- Consumes: `src/perf.rs` existing atomic counters and `mark(&str)`.
- Produces: `perf::record_channel_switch_start()`, `perf::record_first_frame_drawn()`, `perf::current_rss_bytes() -> u64`, and reproducible baseline measurements in `PERF.md`.

- [ ] **Step 1: Write unit test for RSS & channel-switch timing helpers in `src/perf.rs`**

```rust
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
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test perf::tests -- --nocapture`
Expected: FAIL (`current_rss_bytes` / `record_channel_switch_start` not defined).

- [ ] **Step 3: Implement OS-native RSS reader (`GetProcessMemoryInfo` on Windows, `/proc/self/statm` on Linux) and switch-latency timer in `src/perf.rs`**

Extend the 2-second `STREAMTV_PERF=1` log line to also print `rss {:.1} MiB`.

- [ ] **Step 4: Run test to verify it passes**

Run: `cargo test perf::tests -- --nocapture`
Expected: PASS.

- [ ] **Step 5: Create `scripts/bench-perf.ps1`, `scripts/bench-perf.sh`, and record current baseline in `PERF.md`**

Scripts measure and print: `streamtv` binary bytes, `libmpv` bytes, installer/package bytes, unit-bench timings for 10k-channel search and 50k-programme EPG import, and `STREAMTV_PERF=1` startup/playback RSS & CPU%. Record today's baseline (`streamtv.exe` = 26,022,912 B; `libmpv-2.dll` = 121,789,952 B; `vulkan-1.dll` = 1,730,096 B) in `PERF.md`.

- [ ] **Step 6: Commit**

```bash
git add src/perf.rs scripts/bench-perf.ps1 scripts/bench-perf.sh PERF.md
git commit -m "perf: add RSS/switch telemetry and baseline benchmark harness"
```

---

### Task 2: Adaptive `libmpv` Live Cache, Fast Zapping & Async Pre-Warm

**Files:**
- Modify: `src/player/controller.rs`
- Modify: `src/player/mpv.rs`
- Modify: `src/main.rs`

**Interfaces:**
- Consumes: `store::settings_snapshot()`, `Mpv::new`, `perf::record_channel_switch_start`.
- Produces: `mpv::prewarm_library_async()`, `Player::apply_adaptive_cache(paused_or_timeshift: bool)`, fast-zap `libmpv` options (`demuxer-lavf-probesize`, `demuxer-lavf-analyzeduration`, `cache-on-disk`).

- [ ] **Step 1: Write unit tests for adaptive cache option builder in `src/player/controller.rs`**

```rust
#[test]
fn adaptive_cache_uses_small_ram_budget_for_live_and_disk_spill_for_timeshift() {
    let live = build_cache_options(false, 128, Path::new("/tmp/st-cache"));
    assert_eq!(live.max_bytes, "12MiB");
    assert_eq!(live.max_back_bytes, "4MiB");
    assert_eq!(live.cache_on_disk, "no");

    let ts = build_cache_options(true, 128, Path::new("/tmp/st-cache"));
    assert_eq!(ts.max_bytes, "24MiB");
    assert_eq!(ts.cache_on_disk, "yes");
    assert_eq!(ts.cache_dir, "/tmp/st-cache");
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test adaptive_cache_uses_small_ram_budget -- --nocapture`
Expected: FAIL (`build_cache_options` not defined).

- [ ] **Step 3: Implement `build_cache_options`, fast-zap probe options, and `mpv::prewarm_library_async()`**

- In `src/player/controller.rs`:
  - Replace fixed `128MiB` / `64MiB` / `cache-secs=1800` startup options with `build_cache_options(false, ...)`: `demuxer-max-bytes=12MiB`, `demuxer-max-back-bytes=4MiB`, `cache-secs=30`, `demuxer-lavf-probesize=524288`, `demuxer-lavf-analyzeduration=0.8`.
  - When `set_paused(true)` or `seek` activates Timeshift, dynamically apply `cache-on-disk=yes` with `demuxer-cache-dir` in the app's cache folder and `demuxer-max-bytes=24MiB`; reset back to live minimal buffer on `play_target`.
  - Call `perf::record_channel_switch_start()` in `play_target` and `perf::finish_channel_switch_ms()` on `MpvEvent::PlaybackRestart`.
- In `src/player/mpv.rs` & `src/main.rs`:
  - Add `pub fn prewarm_library_async()` that calls `let _ = lib();` on a background thread right after `open_window` completes so DLL load never stalls the first channel zap.

- [ ] **Step 4: Run tests and measure before/after RSS & channel-switch time**

Run: `cargo test player::controller -- --nocapture`
Expected: PASS. Log RAM & switch-time delta in `PERF.md`.

- [ ] **Step 5: Commit**

```bash
git add src/player/controller.rs src/player/mpv.rs src/main.rs PERF.md
git commit -m "perf(player): adaptive live cache, fast-zap probe tuning, and async libmpv prewarm"
```

---

### Task 3: Zero-Copy Native GPU Video Surface (Windows D3D11 + Linux Wayland/X11) with Automatic `"sw"` Fallback

**Files:**
- Create: `src/player/surface.rs`
- Modify: `src/player/mod.rs`
- Modify: `src/player/mpv.rs`
- Modify: `src/player/controller.rs`
- Modify: `src/player/view.rs`

**Interfaces:**
- Consumes: `raw_window_handle::HasWindowHandle`, `Window` bounds & scale factor from `VideoSurfaceView`.
- Produces: `NativeVideoSurface` (`create_child(parent: &Window) -> Result<Self>`, `set_bounds(x, y, w, h, scale)`, `set_visible(bool)`, `wid(&self) -> i64`, `reparent(parent: &Window) -> Result<()>`, `Drop`), and `MpvRenderBackend::{NativeGpu, Software}` with automatic fallback.

- [ ] **Step 1: Write unit tests for backend selection, fallback, and surface lifecycle in `src/player/surface.rs`**

```rust
#[test]
fn test_surface_fallback_to_sw_on_init_error() {
    let backend = select_render_backend(true, Err(anyhow::anyhow!("no gpu")));
    assert_eq!(backend, RenderBackend::Software);
}

#[test]
fn test_surface_reparent_and_lifecycle() {
    let mut state = SurfaceGeometry::default();
    assert!(state.update(10, 20, 1280, 720));
    assert!(!state.update(10, 20, 1280, 720)); // idempotent: no redundant OS resize
    assert!(state.update(0, 0, 640, 360));
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test player::surface::tests -- --nocapture`
Expected: FAIL (`surface` module not defined).

- [ ] **Step 3: Implement `src/player/surface.rs` for Windows & Linux**

- **Windows (`#[cfg(windows)]`):** Create a borderless, input-transparent (`WS_EX_TRANSPARENT` or `HTTRANSPARENT` on `WM_NCHITTEST` so all clicks/hovers/wheel events pass directly to GPUI's `PlayerView`!) child `HWND` (`WS_CHILD | WS_CLIPSIBLINGS | WS_VISIBLE`) under the GPUI window's `HWND`. Pass `wid = hwnd` to `libmpv` with `vo=gpu`, `gpu-context=d3d11`, `hwdec=d3d11va` (fallback `auto-safe`). Position via `SetWindowPos(..., SWP_NOZORDER | SWP_NOACTIVATE)` only when `SurfaceGeometry::update` reports a change.
- **Linux (`#[cfg(target_os = "linux")]`):**
  - On X11: create a child X11 window (`x11rb` `create_window` with input pass-through via XFixes empty input region) and pass `wid` with `vo=gpu`, `gpu-context=x11egl`/`x11vk`, `hwdec=auto-safe`.
  - On Wayland: create a `wl_subsurface` synchronized to the parent `wl_surface` bounds (or OpenGL/Vulkan `mpv_render_context` sharing the WGPU/EGL context when subsurface compositing is unavailable), with `hwdec=auto-safe`.
- **Automatic Fallback:** If `NativeVideoSurface::create_child` or `vo=gpu` fails (e.g., RDP, headless CI, broken GPU driver, or `STREAMTV_SW_RENDER=1`), seamlessly initialize the existing `"sw"` render context (`hwdec=auto-copy`) so playback always works.

- [ ] **Step 4: Wire `NativeVideoSurface` into `mpv.rs`, `controller.rs`, and `view.rs`**

- When `RenderBackend::NativeGpu` is active:
  - Skip spawning the `mpv-render` software thread, skip `buf: Vec<Block>`, skip `VideoFrame`, and skip `VideoFrameState` 60 fps texture uploads completely.
  - Keep Floating HUD, Stats Overlay, REC badge, and PiP controls rendered cleanly above the video region (using transparent cutout / layered overlay on Windows and subsurface stacking on Linux).
  - Support reparenting when entering/exiting PiP and independent surfaces for the Preview window.

- [ ] **Step 5: Run tests and measure 1080p60 playback CPU% & RAM before/after**

Run: `cargo test player:: -- --nocapture`
Expected: PASS. Record CPU% (target `≥ 80%` drop) and RSS delta in `PERF.md`.

- [ ] **Step 6: Commit**

```bash
git add src/player/surface.rs src/player/mod.rs src/player/mpv.rs src/player/controller.rs src/player/view.rs PERF.md
git commit -m "perf(player): add zero-copy native GPU video surface with automatic sw fallback"
```

---

### Task 4: OSD Mouse-Move Throttling, Native `cropdetect` Auto-Crop & Hidden-Window Video Suspend

**Files:**
- Modify: `src/player/view.rs`
- Modify: `src/player/controller.rs`
- Modify: `src/player/aspect.rs`
- Modify: `src/ui/app.rs`

**Interfaces:**
- Consumes: `PlayerView::poke`, `Player::set_video_suspended(bool)`, `aspect::parse_cropdetect_metadata(&str) -> Option<(f32, f32)>`.
- Produces: Throttled `poke` (≤ 10 Hz), zero-readback `lavfi=[cropdetect]` auto-crop support, and automatic video pause/suspend when main window is minimized/hidden without PiP.

- [ ] **Step 1: Write unit tests for poke throttling, `cropdetect` parsing, and hidden-window suspend**

```rust
#[test]
fn test_poke_throttle_skips_redundant_repaints_within_150ms() {
    let t0 = Instant::now();
    assert!(!should_notify_on_mouse_move(true, t0, t0 + Duration::from_millis(50)));
    assert!(should_notify_on_mouse_move(true, t0, t0 + Duration::from_millis(160)));
    assert!(should_notify_on_mouse_move(false, t0, t0 + Duration::from_millis(10)));
}

#[test]
fn test_hidden_window_suspends_and_resumes_video() {
    assert!(should_suspend_video(true, false, false));  // minimized, no PiP -> suspend
    assert!(!should_suspend_video(true, true, false));  // minimized, PiP active -> keep running
    assert!(!should_suspend_video(false, false, false)); // visible -> keep running
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test test_poke_throttle test_hidden_window_suspends -- --nocapture`
Expected: FAIL.

- [ ] **Step 3: Implement throttling, `cropdetect` integration, and hidden-window suspend**

- In `src/player/view.rs`: guard `on_mouse_move` with `should_notify_on_mouse_move(controls_visible, self.last_activity, now)` so moving the mouse across the video doesn't spawn 60+ timers/sec or repaint the HUD on every pixel.
- In `src/player/aspect.rs` & `src/player/controller.rs`: when `aspect_mode == "auto"` on `RenderBackend::NativeGpu`, attach `vf=lavfi=[cropdetect=limit=24:round=2:reset=30]` and read `vf-metadata/cropdetect` at 1 Hz (zero CPU pixel readback); keep existing `detect_bars` only for `"sw"` fallback.
- In `src/ui/app.rs` & `src/player/controller.rs`: when the main window is minimized and neither PiP nor recording is active, set `vid=no` (audio continues if desired or paused per user state) and hide the native surface; restore `vid=auto` immediately on window restore.

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test player:: -- --nocapture`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/player/view.rs src/player/controller.rs src/player/aspect.rs src/ui/app.rs
git commit -m "perf(ui): throttle OSD mouse-move repaints, use native cropdetect, and suspend hidden video"
```

---

### Task 5: Logo Cache Right-Sizing & Allocator / SQLite Memory Hygiene

**Files:**
- Modify: `src/ui/image_cache.rs`
- Modify: `src/store.rs`

**Interfaces:**
- Consumes: `LruImageCache`, `store::init_db`.
- Produces: `store::reclaim_memory()` (calls `mi_collect(true)` + SQLite `PRAGMA shrink_memory`), right-sized `96×96` / `4 MiB` logo cache, and tuned SQLite pragmas.

- [ ] **Step 1: Write unit tests for logo decode bounds and SQLite pragmas**

```rust
#[test]
fn image_cache_constants_fit_compact_memory_budget() {
    assert!(MAX_PIXELS <= 96 * 96);
    assert!(BUDGET_BYTES <= 4 * 1024 * 1024);
    assert!(MAX_DECODE_ALLOC <= 8 * 1024 * 1024);
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test image_cache_constants_fit_compact_memory_budget -- --nocapture`
Expected: FAIL (`MAX_PIXELS` is `512*512`, `BUDGET_BYTES` is `32 MiB`).

- [ ] **Step 3: Update `src/ui/image_cache.rs` and `src/store.rs`**

- In `src/ui/image_cache.rs`: set `MAX_PIXELS = 96 * 96`, `BUDGET_BYTES = 4 * 1024 * 1024`, `MAX_DECODE_ALLOC = 8 * 1024 * 1024`, `MAX_DOWNLOAD_BYTES = 1024 * 1024`, `MAX_QUEUE_LEN = 32`, worker count = `2`. Also avoid decoding the image header twice (`reader.into_dimensions()` followed by creating a second `ImageReader` — reuse format detection cleanly).
- In `src/store.rs`:
  - Apply SQLite pragmas in `init_db`: `PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA cache_size = -2000; PRAGMA temp_store = FILE; PRAGMA busy_timeout = 5000;`.
  - Add `pub fn reclaim_memory()` invoking `PRAGMA shrink_memory` on the DB connection and `libmimalloc_sys::mi_collect(true)` (via `mimalloc` crate or `unsafe extern "C"`) after large playlist/EPG imports.

- [ ] **Step 4: Run tests and log RAM reduction in `PERF.md`**

Run: `cargo test image_cache store:: -- --nocapture`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/ui/image_cache.rs src/store.rs PERF.md
git commit -m "perf(mem): right-size logo cache to 96x96/4MiB and add SQLite + mimalloc reclaim"
```

---

### Task 6: Streaming XMLTV `.xml.gz` EPG Parser & Batched SQLite Writer

**Files:**
- Modify: `src/iptv/epg.rs`

**Interfaces:**
- Consumes: `flate2::read::MultiGzDecoder`, `quick_xml::Reader::from_reader`, `store::reclaim_memory()`.
- Produces: `stream_xmltv_into_db<R: BufRead>(reader: R, conn: &mut Connection, source_id: i64, min_stop_ts: i64) -> Result<(usize, usize)>`.

- [ ] **Step 1: Write unit test for streaming XMLTV parsing and 128 MiB cap + rollback**

```rust
#[test]
fn test_streaming_xmltv_enforces_size_limit_and_rollback() {
    // 1. Verify valid gzipped XMLTV streams directly into SQLite with exact counts.
    // 2. Verify a reader exceeding MAX_DECOMPRESSED_XMLTV_BYTES returns Err and leaves
    //    existing epg_programmes rows untouched (transaction rolled back).
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test test_streaming_xmltv_enforces_size_limit_and_rollback -- --nocapture`
Expected: FAIL (`stream_xmltv_into_db` not defined).

- [ ] **Step 3: Implement `stream_xmltv_into_db` in `src/iptv/epg.rs`**

- Wrap input stream (file or HTTP body) in a `CountingReader` capped at `MAX_DECOMPRESSED_XMLTV_BYTES` + `BufReader::with_capacity(64 * 1024, ...)` (detecting gzip magic bytes `1f 8b` by peeking the first 2 bytes of `BufReader` without allocating the whole file).
- Parse with `quick_xml::Reader::from_reader` reusing a single `buf: Vec<u8>` (`buf.clear()` per event).
- Insert `epg_channels` and `epg_programmes` via `tx.prepare_cached(...)` directly inside a single SQLite transaction (flushing in batches of 1,000), never materializing a full `Vec<EpgProgramme>` in RAM.
- Call `crate::store::reclaim_memory()` after commit.

- [ ] **Step 4: Run tests and benchmark 50k-programme `.xml.gz` import speed & peak RSS**

Run: `cargo test iptv::epg -- --nocapture`
Expected: PASS. Log import speed & peak RSS delta in `PERF.md`.

- [ ] **Step 5: Commit**

```bash
git add src/iptv/epg.rs PERF.md
git commit -m "perf(epg): stream gzipped XMLTV directly into SQLite without full-file buffering"
```

---

### Task 7: SQLite Schema Optimization & In-Memory `CatalogIndex`

**Files:**
- Modify: `src/iptv/store.rs`
- Modify: `src/iptv/merge.rs`
- Modify: `src/ui/pages/tv.rs`
- Modify: `src/ui/app.rs`

**Interfaces:**
- Consumes: `CATALOG_GEN`, `fold_vietnamese(&str)`.
- Produces: `CatalogIndex` (`snapshot() -> Arc<CatalogIndex>`, `query(&self, q: &ChannelQuery<'_>) -> Vec<usize>`, `invalidate()`), denormalized `stream_count` / `alive_stream_count` / `eff_search_name` columns on `channels`, and `test_v010_db_migration_preserves_user_state`.

- [ ] **Step 1: Write unit tests for v0.1.0 migration safety and `< 1 ms` `CatalogIndex` search**

```rust
#[test]
fn test_v010_db_migration_preserves_user_state() {
    // Build a v0.1.0 schema in-memory DB with channels + channel_state (favorite, custom_name,
    // custom_number, last_stream_key), run migrate_schema(), verify all user state survives
    // and eff_search_name matches folded custom_name.
}

#[test]
fn catalog_index_queries_10k_channels_under_2ms() {
    // Populate 10,000 channels, warm CatalogIndex, measure Vietnamese accent-insensitive search.
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test test_v010_db_migration catalog_index_queries_10k -- --nocapture`
Expected: FAIL.

- [ ] **Step 3: Implement schema denormalization & `CatalogIndex` in `src/iptv/store.rs`**

- Add `eff_search_name TEXT NOT NULL DEFAULT ''`, `stream_count INTEGER NOT NULL DEFAULT 0`, `alive_stream_count INTEGER NOT NULL DEFAULT 0` via `migrate_schema` (idempotent `ALTER TABLE`) and populate them inside `rebuild_channels_tx` and whenever `custom_name` or `stream_health` updates.
- Use `prepare_cached` for all hot SQLite queries and `fold_vietnamese_into(&str, &mut String)` in `src/iptv/merge.rs` to eliminate per-row heap allocations.
- Build a global `RwLock<Option<Arc<CatalogIndex>>>` storing compact channel records + pre-folded `eff_search_name: Box<str>` + group index; rebuild lazily once per `CATALOG_GEN` bump.
- Route `TvSidebar` and `Command Palette` (`src/ui/app.rs`) searches through `CatalogIndex` so typing in the search box does zero SQLite lock acquisitions and zero string allocations per channel.

- [ ] **Step 4: Run tests and log search/rebuild speedup in `PERF.md`**

Run: `cargo test iptv::store iptv::merge -- --nocapture`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/iptv/store.rs src/iptv/merge.rs src/ui/pages/tv.rs src/ui/app.rs PERF.md
git commit -m "perf(catalog): denormalize channel counts and add in-memory CatalogIndex for <1ms search"
```

---

### Task 8: Native Lightweight `Scrollbar` & Inline Lucide Icon Subset

**Files:**
- Create: `src/ui/scrollbar.rs`
- Modify: `src/ui/widgets.rs`
- Modify: `src/ui/mod.rs`
- Modify: `src/assets.rs`

**Interfaces:**
- Consumes: `gpui::ScrollHandle`, `gpui::UniformListScrollHandle`, `Pal`.
- Produces: `crate::ui::scrollbar::{Scrollbar, ScrollbarMode}` drop-in replacement for `gpui_kit::component::scroll`, and self-contained `Assets` with zero dependency on `gpui_kit::assets::AllAssets`.

- [ ] **Step 1: Audit every `icon("...")` call across `src/` and write an asset completeness test in `src/assets.rs`**

```rust
#[test]
fn all_used_svg_icons_load_without_gpui_kit_assets() {
    for name in REQUIRED_ICONS {
        let path = format!("icons/{name}.svg");
        let bytes = Assets.load(&path).expect("load ok").expect("icon exists");
        assert!(bytes.starts_with(b"<svg"));
    }
}
```

- [ ] **Step 2: Run test to verify it fails once `AllAssets` fallback is removed**

Run: `cargo test all_used_svg_icons_load -- --nocapture`
Expected: FAIL for icons currently served by `gpui_kit::assets::AllAssets`.

- [ ] **Step 3: Inline the exact ~40 used Lucide SVG paths in `src/assets.rs` and implement `src/ui/scrollbar.rs`**

- `src/assets.rs`: embed only the Lucide icon `<path>` strings actually referenced by `src/`; remove `gpui_kit::assets::AllAssets` fallback.
- `src/ui/scrollbar.rs`: implement vertical `Scrollbar` (~120 LOC) supporting `ScrollbarMode::Always` and `ScrollbarMode::Hover`, thumb dragging, and track click using `gpui::canvas` + `ScrollHandle`, matching the exact `PageScroll` API in `src/ui/widgets.rs`.

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test assets:: scrollbar:: -- --nocapture`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/ui/scrollbar.rs src/ui/widgets.rs src/ui/mod.rs src/assets.rs
git commit -m "refactor(ui): replace gpui-kit scrollbar and AllAssets with minimal native implementations"
```

---

### Task 9: Native Lightweight `TextInput` Replacing `gpui-kit::component::input`

**Files:**
- Create: `src/ui/text_input.rs`
- Modify: `src/ui/mod.rs`
- Modify: `src/ui/app.rs`
- Modify: `src/ui/pages/tv.rs`
- Modify: `src/ui/pages/epg.rs`
- Modify: `src/ui/pages/epg_panel.rs`
- Modify: `src/ui/pages/sources.rs`
- Modify: `src/ui/pages/settings.rs`

**Interfaces:**
- Consumes: `gpui::EntityInputHandler`, `gpui::FocusHandle`, `Pal`.
- Produces: `crate::ui::text_input::{Input, InputState, InputEvent}` with API parity (`new`, `placeholder`, `value`, `set_value`, `focus`, `InputEvent::Change`, `InputEvent::PressEnter`, `InputEvent::Blur`).

- [ ] **Step 1: Write unit tests for UTF-8 Vietnamese editing, selection, and word/char cursor navigation in `src/ui/text_input.rs`**

```rust
#[test]
fn test_text_input_vietnamese_utf8_editing() {
    let mut buf = TextBuffer::new("Việt Nam 4K");
    buf.move_left();
    buf.backspace(); // removes '4'
    assert_eq!(buf.text(), "Việt Nam K");
    buf.select_all();
    buf.replace_selection("Truyền hình");
    assert_eq!(buf.text(), "Truyền hình");
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test test_text_input_vietnamese_utf8_editing -- --nocapture`
Expected: FAIL (`text_input` module not defined).

- [ ] **Step 3: Implement `src/ui/text_input.rs` (~350 LOC) and switch all pages + `app.rs` to use it**

Support: single-line text editing, UTF-8 grapheme cursor movement (`unicode-segmentation`), IME composition via `EntityInputHandler`, Shift+Arrow / mouse selection, Ctrl+A/C/V/X clipboard, Backspace/Delete, Home/End, Enter/Escape events, placeholder text, and theme styling from `Pal`.

- [ ] **Step 4: Run full test suite**

Run: `cargo test`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/ui/text_input.rs src/ui/mod.rs src/ui/app.rs src/ui/pages/
git commit -m "refactor(ui): replace gpui-kit Input with lightweight native TextInput"
```

---

### Task 10: Remove `gpui-kit`, Trim Crate Features & Tune Release Profile (`< 10 MB` Binary)

**Files:**
- Modify: `Cargo.toml`
- Modify: `vendor/gpui-pre/Cargo.toml`
- Modify: `vendor/gpui-pre-windows/Cargo.toml`
- Modify: `src/main.rs`
- Modify: `src/ui/mod.rs`
- Modify: `src/ui/topbar_drag.rs`
- Modify: `src/i18n.rs`
- Modify: all `use gpui_kit::*` imports across `src/` → `use gpui::*`

**Interfaces:**
- Consumes: Direct `gpui-pre` (`package = "gpui-pre"`), `gpui-pre-windows` (Windows), `gpui-pre-linux` (Linux).
- Produces: Release binary `streamtv.exe` (Windows) and `streamtv` (Linux) `< 10 MB` uncompressed (target `6–8 MB`), with `gpui-kit`, `gpui-component`, `gpui-base`, `gpui-kit-assets`, `reqwest`, `tokio`, `h2`, `html5ever`, `markdown`, `lsp-types`, `ropey`, duplicate `resvg 0.45.1`, and unused `image` codecs completely removed from `Cargo.lock`.

- [ ] **Step 1: Replace `gpui-kit` with direct `gpui-pre` + platform backends in `Cargo.toml` and update imports**

- Remove `gpui-kit = "0.10"`.
- Add `gpui = { path = "vendor/gpui-pre" }` and platform-specific `gpui_windows = { path = "vendor/gpui-pre-windows" }` / `gpui_linux = { path = "vendor/gpui-pre-linux" }`.
- In `vendor/gpui-pre/Cargo.toml` and `vendor/gpui-pre-windows/Cargo.toml`: trim `image` features to `["png", "jpeg", "webp", "gif", "ico"]` (drop `bmp`, `dds`, `exr`, `ff`, `hdr`, `pnm`, `qoi`, `tga`, `tiff`, `rayon`).
- In `Cargo.toml` `[profile.release]`: set `opt-level = "z"`, `lto = "fat"`, `codegen-units = 1`, `panic = "abort"`, `strip = "symbols"`.
- Remove `gpui_kit::component::Theme`, `gpui_kit::component::set_locale`, and `gpui_kit::base::TextSelection::end` (no longer needed once `gpui-component` is gone).

- [ ] **Step 2: Build release binary and run full test suite**

Run: `cargo test; cargo build --release`
Expected: `cargo test` PASS, `cargo build --release` succeeds with 0 errors.

- [ ] **Step 3: Verify uncompressed binary size `< 10 MB` and record in `PERF.md`**

Run: `(Get-Item target\release\streamtv.exe).Length` (Windows) / `stat -c%s target/release/streamtv` (Linux).
Expected: `< 10,485,760` bytes (target `6–8 MB`, down from `26,022,912` bytes). If `> 9.5 MB`, inspect PE/ELF symbol sizes (`cargo bloat --release`) and trim remaining dead features (`schemars`, unused `windows` features) before committing.

- [ ] **Step 4: Commit**

```bash
git add Cargo.toml Cargo.lock vendor/ src/ PERF.md
git commit -m "perf(size): remove gpui-kit bloat, trim image codecs, enable fat LTO + opt-level=z (<10MB binary)"
```

---

### Task 11: Minimal IPTV `libmpv-2.dll` Build Pipeline & `< 10 MB` Windows/Linux Packaging

**Files:**
- Create: `packaging/windows/build-minimal-mpv.sh`
- Create: `.github/workflows/build-minimal-mpv.yml`
- Modify: `build.rs`
- Modify: `packaging/windows/streamtv.iss`
- Modify: `packaging/windows/build-portable.ps1`
- Modify: `packaging/linux/build-deb.sh`
- Modify: `packaging/linux/build-appimage.sh`

**Interfaces:**
- Consumes: `target/release/streamtv.exe` / `target/release/streamtv`, pinned minimal `libmpv-2.dll` artifact + SHA-256.
- Produces: Minimal IPTV `libmpv-2.dll` (`~12–14 MB`, D3D11-only, no bundled `vulkan-1.dll`), Windows `StreamTV-*-win64-setup.exe` (`< 10 MB`), Windows Portable `.7z` (`< 10 MB`), and Linux `.deb` (`< 10 MB`), all verified without UPX.

- [ ] **Step 1: Create `packaging/windows/build-minimal-mpv.sh` and `.github/workflows/build-minimal-mpv.yml`**

Cross-compile minimal FFmpeg + `libmpv` (`x86_64-w64-mingw32`) with:
- FFmpeg: `--disable-everything --disable-programs --disable-doc --enable-network --enable-protocol=http,https,tcp,udp,rtp,file,crypto,tls,concat,data --enable-demuxer=hls,mpegts,mp4,mov,flv,matroska,dash,rtsp,rtp,sdp,aac,mp3,ogg,srt,webvtt,ass --enable-decoder=h264,hevc,vp8,vp9,av1,mpeg2video,mpeg4,aac,mp3,mp2,ac3,eac3,opus,flac,vorbis,dvbsub,pgssub,srt,ass,webvtt --enable-parser=h264,hevc,mpegvideo,mpeg4video,aac,mpegaudio,ac3,opus --enable-bsf=h264_mp4toannexb,hevc_mp4toannexb,aac_adtstoasc --enable-hwaccel=h264_d3d11va,h264_d3d11va2,hevc_d3d11va,hevc_d3d11va2,vp9_d3d11va,av1_d3d11va --enable-filter=cropdetect,equalizer,yadif,scale,format,aformat --enable-schannel` (uses Windows native SChannel TLS — zero OpenSSL/GnuTLS bloat!).
- `libmpv`: `-Dlibmpv=true -Dcplayer=false -Dlua=disabled -Djavascript=disabled -Dvapoursynth=disabled -Ddvdnav=disabled -Dlibbluray=disabled -Dlibarchive=disabled -Dvulkan=disabled -Dshaderc=disabled -Dspirv-cross=disabled -Dd3d11=enabled -Dd3d-hwaccel=enabled -Dwasapi=enabled`.
- Strip symbols (`x86_64-w64-mingw32-strip --strip-unneeded libmpv-2.dll`).

- [ ] **Step 2: Update `build.rs`, `packaging/windows/streamtv.iss`, `packaging/windows/build-portable.ps1`, and Linux scripts**

- Remove bundled `vulkan-1.dll` copy from `build.rs`, `streamtv.iss`, and `build-portable.ps1` (Windows uses D3D11 natively; `mpv.rs` still tolerates system `vulkan-1.dll` if present).
- Point `build.rs` `MPV_URL` & `MPV_SHA256` to the pinned minimal IPTV `libmpv-2.dll` release asset.
- Add `.7z` (LZMA2 ultra) output option to `build-portable.ps1` alongside `.zip`, and add automated `< 10 MB` size-gate assertions to `build-portable.ps1`, `build-deb.sh`, and `streamtv.iss` post-build check.

- [ ] **Step 3: Build packages and verify all final targets in `PERF.md`**

Verify:
1. `target/release/streamtv.exe` < 10 MB and `target/release/streamtv` < 10 MB.
2. `dist/StreamTV-*-win64-setup.exe` < 10 MB, `dist/StreamTV-*-win64-portable.7z` < 10 MB, `dist/streamtv_*_amd64.deb` < 10 MB.
3. Full manual & automated verification across 4 UI Presets, PiP, Preview, EPG, Catch-up, Recording, Timeshift, Xtream, AceStream, Health Check, and Portable mode.
4. Update `PERF.md` with final Before vs. After scorecard confirming `≥ 2×` speed and `≥ 80%` RAM/CPU reduction.

- [ ] **Step 4: Commit**

```bash
git add packaging/ .github/workflows/build-minimal-mpv.yml build.rs PERF.md
git commit -m "build(packaging): add minimal IPTV libmpv pipeline and enforce <10MB package budget"
```

