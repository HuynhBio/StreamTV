# StreamTV Optimization Design Specification

**Date:** 2026-12-31  
**Target Platforms:** Windows (x86_64) & Linux (Wayland / X11, x86_64)  
**Status:** Approved by user

---

## 1. Intent & Why

StreamTV is a standalone native IPTV desktop player written in Rust 2024 + GPUI + `libmpv` + SQLite. While it already avoids Electron/WebView overhead, current release builds still suffer from:

- **Oversized binary & distribution:** `streamtv.exe` is **26.0 MB** (`.text` 20.1 MB, `.rdata` 4.5 MB) due to `gpui-kit` pulling 714 crates (`gpui-component`, `gpui-base`, `gpui-kit-assets`, `reqwest`, `tokio`, `h2`, `html5ever`, `markdown`, `lsp-types`, `ropey`, duplicate `resvg 0.45.1`, 15 `image` formats). On Windows, `third_party/mpv/libmpv-2.dll` adds **121.8 MB** + `vulkan-1.dll` **1.7 MB** (~149.5 MB uncompressed).
- **High playback CPU & RAM:** `src/player/mpv.rs` uses `hwdec=auto-copy` with `libmpv`'s Software Render API (`"sw"`), copying every 60 fps decoded frame from VRAM back to CPU RAM, running a per-pixel alpha pass on the CPU, holding multiple full-frame buffers (`buf` + `VideoFrame` + `old_frames`), and re-uploading textures to the GPU every frame. Default `timeshift_mb = 128` reserves up to **192 MiB RAM** (`128 MiB` forward + `64 MiB` back) in `libmpv` even when watching live TV without pausing. `LruImageCache` decodes channel logos up to `512×512` (1 MB/logo, 32 MiB budget) for `36×36px` UI tiles.
- **Avoidable latency & memory spikes:** `src/iptv/epg.rs` decompresses entire `.xml.gz` files (up to 128 MiB) into RAM before parsing; `src/iptv/store.rs` round-trips every channel through `payload_json`, runs correlated `COUNT(*)` subqueries, and allocates folded Vietnamese strings per row on every search keystroke; `src/player/view.rs` spawns a hide timer and calls `cx.notify()` on every `on_mouse_move` pixel.

The goal is to make StreamTV genuinely lightweight, instant, and resource-minimal without losing a single existing feature.

---

## 2. Quantitative Goals & Constraints

| Dimension | Baseline (Measured) | Target |
|---|---|---|
| **Platform Support** | Windows (D3D11/Win32) & Linux (Wayland/X11) | Windows & Linux parity maintained |
| **Feature Parity** | Full IPTV suite (4 UI Presets, Theme Studio, PiP, Preview, EPG, Catch-up, Recording, Timeshift, Health Check, Xtream, AceStream, UDPxy, SOCKS5, SMTC/MPRIS, Tray, Portable, VI/EN) | **100% preserved** (zero removed features) |
| **Executable Size (Uncompressed)** | `streamtv.exe`: **26.0 MB** | **`< 10 MB`** (target **6–8 MB**) on Windows & Linux |
| **Distributable Package Size** | Windows Setup / Portable: **~55–60 MB** (149.5 MB unpacked) | **Windows `Setup.exe` (`lzma2/ultra64`), Portable `.7z`, and Linux `.deb`: `< 10 MB`** (target **6.5–8.5 MB**), offline-ready with minimal `libmpv-2.dll`, **no UPX** |
| **Speed (Startup, Channel Switch, Search, EPG Import)** | Measured baseline via `STREAMTV_PERF=1` & bench harness | **≥ 2× faster** across startup-to-first-frame, channel zapping, catalog search, and EPG/M3U import |
| **Active RAM & CPU Usage** | Measured baseline at 1080p60 playback & idle | **≥ 80% reduction** (use ≤ 20% of current process CPU and RAM) |

### Non-Goals & Anti-Goals
- **No UPX / executable packers:** Avoid Windows Defender false positives and startup decompression penalties.
- **No WebView/Electron rewrite:** WebKitGTK/WebView2 violates the RAM budget on Linux/Windows and loses GPUI custom rendering.
- **No feature cuts or degraded security:** Keep SSRF/CRLF guards, atomic settings writes, self-healing SQLite, and 100% UI preset fidelity.
- **No unmeasured optimizations:** Every phase must record before/after metrics in `PERF.md` and revert neutral or regressive changes.

---

## 3. Approaches Considered

1. **Option 1 (Binary-only `< 10 MB`, external/downloaded `libmpv`):** Shrink `streamtv.exe` to 6–8 MB, fetch `libmpv-2.dll` on first launch. *Rejected alone* because offline Windows users cannot play immediately and the downloaded `libmpv` still consumes 122 MB on disk.
2. **Option 2 (Compressed bundle `< 10 MB` only):** Build minimal `libmpv` + compress with LZMA2, without enforcing `< 10 MB` on the uncompressed `streamtv` binary. *Rejected alone* because keeping `gpui-kit` bloat wastes RAM, compile time, and disk space.
3. **Option 3 (Unpacked folder `< 10 MB` via UPX + OS media backends):** Pack `.exe` and `.dll` with UPX or replace `libmpv` with Media Foundation / GStreamer. *Rejected* due to Windows Defender false positives and loss of IPTV protocol/codec parity (UDP/RTP, ClearKey DASH, HLS headers, `stream-record`, AceStream).
4. **Selected Approach (Combined Option 1 + Option 2, No UPX):**
   - Enforce **`< 10 MB` on the uncompressed `streamtv` binary** (6–8 MB) by replacing `gpui-kit` with direct `gpui-pre` + minimal local `Input`/`Scrollbar`/icon assets + Cargo size tuning.
   - Enforce **`< 10 MB` on the offline-ready Windows installer (`Setup.exe` LZMA2) / Portable `.7z` and Linux `.deb`** by building a **minimal IPTV `libmpv-2.dll`** (~12–14 MB, D3D11-only on Windows) and removing the bundled `vulkan-1.dll` (1.7 MB).

---

## 4. Architecture of the 5 Optimization Pillars

### Pillar 1: Baseline Telemetry & Automated Benchmark Harness
- Extend `src/perf.rs` and add an automated benchmark/measurement script (`scripts/bench-perf.ps1` & `scripts/bench-perf.sh`) plus `PERF.md` ledger.
- Capture reproducible baseline numbers for: binary/bundle sizes, startup-to-window & startup-to-first-frame ms, channel switch latency, 10k-channel search latency, 50 MB `.xml.gz` EPG import time & peak RSS, 1080p60 playback steady-state RSS & CPU%.

### Pillar 2: Zero-Copy GPU Video Rendering & Event Throttling (-80% CPU, -60+ MB RAM)
- **Windows:** Embed a native borderless child `HWND` (`WS_CHILD | WS_CLIPSIBLINGS`) or D3D11/DirectComposition surface bound to `libmpv` via `--wid` / `gpu-context=d3d11` + `hwdec=d3d11va` (with transparent overlay window/layering for GPUI Floating HUD, PiP, and Preview, and automatic fallback to `"sw"` if hardware init fails). Eliminate per-frame VRAM→RAM→VRAM copies, CPU alpha loop, `buf: Vec<Block>`, and `old_frames` retention.
- **Linux:** Use native Wayland subsurface / X11 child window (`--wid` + `gpu-context=waylandvk/x11vk/wayland/x11` + `hwdec=auto-safe` VAAPI/NVDEC) with GPUI overlay compositing and `"sw"` fallback.
- **Idle/Hidden Suspend:** Pause video rendering (`vid=no` or `rc_render` gate) when the main window is minimized/hidden and PiP is not active; resume seamlessly on restore.
- **OSD & Auto-Crop Throttling:** Throttle `PlayerView::on_mouse_move` to ≤ 10 Hz (skip `cx.spawn`/`cx.notify()` when controls are already visible and last poke < 150 ms); run `detect_bars` only when `aspect_mode == "auto"` on a downsampled frame at ≤ 1 Hz (or via `mpv` native `cropdetect` filter `lavfi=[cropdetect]` with zero CPU frame readback!).

### Pillar 3: Adaptive Memory Management (-80% Total RAM)
- **Adaptive `libmpv` Live Cache:** Default live playback to `demuxer-max-bytes=12MiB`, `demuxer-max-back-bytes=4MiB`, `cache-secs=30`. When the user pauses or seeks back (Timeshift), dynamically switch to configured `timeshift_mb` with `cache-on-disk=yes` (`demuxer-cache-dir` in temp/cache dir) so long Timeshift buffers do not bloat RAM.
- **Logo Cache Right-Sizing (`src/ui/image_cache.rs`):** Downscale decoded channel logos to `96×96px` (`MAX_PIXELS = 96 * 96`), shrink `BUDGET_BYTES` from `32 MiB` to `4 MiB`, `MAX_DECODE_ALLOC` to `8 MiB`, `MAX_DOWNLOAD_BYTES` to `1 MiB`, and limit background image workers to 2.
- **SQLite & Allocator Hygiene:** Tune SQLite (`PRAGMA cache_size = -2000` [2 MiB], `PRAGMA journal_mode = WAL`, `PRAGMA temp_store = FILE`, `PRAGMA synchronous = NORMAL`) and call `mi_collect(true)` after large playlist/EPG imports to return freed arenas to the OS immediately.

### Pillar 4: ≥ 2× Speed Across Startup, Zapping, Search, and EPG/M3U Import
- **Async `libmpv` Pre-Warm & Fast Zapping:** Pre-load `libmpv` dynamic library and initialize the idle handle on a background thread immediately after the first UI frame paints (non-blocking). Tune `demuxer-lavf-probesize=524288`, `demuxer-lavf-analyzeduration=0.8`, `hls-bitrate=max`, `tls-verify=no` (preserving existing proxy/header semantics) to cut channel switch latency by ≥ 50%.
- **Streaming XMLTV EPG Pipeline (`src/iptv/epg.rs`):** Replace `maybe_gunzip` full-buffer decompression with streaming `BufReader<MultiGzDecoder<R>>` fed directly into `quick_xml::Reader::from_reader` (reusing a single byte buffer `Vec<u8>`), inserting into SQLite in batches of 1,000 rows inside a single transaction using `prepare_cached`. Peak RAM drops from ~250 MB to `< 4 MB`; import speed increases 3–5×.
- **Schema & In-Memory Catalog Index (`src/iptv/store.rs`):**
  - Replace `source_entries.payload_json` JSON serialization with structured columns (or compact binary `bincode`/postcard-free direct columns) and denormalize `stream_count`, `alive_stream_count`, and `eff_search_name` onto `channels`.
  - Maintain a compact in-memory `CatalogIndex` (sorted `Vec` of lightweight channel metadata + pre-folded `search_name`) invalidated by `CATALOG_GEN`, eliminating SQLite round-trips and per-row `fold_vietnamese` allocations on every keystroke (`< 1 ms` search on 50k channels).

### Pillar 5: Binary `< 10 MB` & Minimal IPTV `libmpv` Packaging
- **Remove `gpui-kit` Bloat:** Depend directly on vendored `gpui-pre` + `gpui-pre-platform` (`gpui-pre-windows` / `gpui-pre-linux`). Replace the only two used `gpui-component` widgets with focused local modules: `src/ui/text_input.rs` (~350 LOC) and `src/ui/scrollbar.rs` (~120 LOC). Inline the ~40 actually-used Lucide SVGs in `src/assets.rs`.
- **Dependency Diet:** Trim `image` features in `vendor/gpui-pre` and `vendor/gpui-pre-windows` to `png, jpeg, webp, gif, ico` (removing `exr`, `tiff`, `hdr`, `dds`, `pnm`, `qoi`, `tga`, `bmp`, `ff`, `rayon`); remove duplicate `resvg 0.45.1`, `reqwest`, `tokio`, `h2`, `html5ever`, `markdown`, `lsp-types`, `ropey`, `schemars`.
- **Release Profile:** Set `opt-level = "z"`, `lto = "fat"`, `codegen-units = 1`, `panic = "abort"`, `strip = "symbols"` in `Cargo.toml` (with `#[inline]` preserved on hot pixel/search loops if benchmarks show any regression vs `opt-level = "s"`).
- **Minimal IPTV `libmpv-2.dll` Build Pipeline:** Add `packaging/windows/build-minimal-mpv.sh` (Docker/MinGW or GitHub Actions cross-compile) building FFmpeg + `libmpv` with only IPTV-required demuxers (`hls,mpegts,mp4,mov,flv,matroska,dash,rtsp,rtp,sdp,aac,mp3`), protocols (`http,https,tcp,udp,rtp,file,crypto,tls,concat`), decoders (`h264,hevc,vp9,av1,mpeg2video,mpeg4,aac,mp3,mp2,ac3,eac3,opus,flac,vorbis,dvbsub,srt,ass,webvtt`), and hardware decoders (`d3d11va,dxva2`) — reducing `libmpv-2.dll` from **121.8 MB → ~12–14 MB**. Drop `vulkan-1.dll` from Windows installer/portable bundles.

---

## 5. Verification Criteria

Every milestone is complete only when:
1. `cargo test` passes 100% (including new unit/regression tests).
2. Uncompressed `streamtv.exe` (Windows) and `streamtv` (Linux) are `< 10 MB`.
3. Windows `StreamTV-*-win64-setup.exe`, Portable `.7z`, and Linux `.deb` are `< 10 MB` (no UPX).
4. `PERF.md` records measured before/after metrics proving ≥ 2× speed improvement and ≥ 80% RAM & CPU reduction under identical test streams/playlists.

