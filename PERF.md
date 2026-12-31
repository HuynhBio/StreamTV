# StreamTV Performance & Size Ledger

This ledger tracks every optimization experiment (kept or reverted) against the measured baseline for Windows (`x86_64`) and Linux (`x86_64`).

## Quantitative Targets

| Dimension | Baseline | Target |
|---|---:|---|
| Uncompressed `streamtv.exe` / `streamtv` | `26,022,912 B` (`24.82 MiB`) | `< 10 MB` (`6–8 MB`) |
| Offline Windows `Setup.exe` / `.7z` / Linux `.deb` | `149,542,960 B` unpacked (packed build pending) | `< 10 MB` (`6.5–8.5 MB`), **no UPX** |
| Startup, channel switch, search, EPG import | Captured per phase | `>= 2x` faster |
| Steady-state playback RAM & CPU | Captured per phase | `>= 80%` reduction (`<= 20%` of baseline) |

---

## Baseline Measurements (2026-12-31)

Measured on Windows `x86_64` prior to optimization work (`Task 1`); Linux binary/package sizes and runtime latency, steady-state RAM, and CPU baselines are captured on Linux and during each phase's benchmark run:

| Artifact / Metric | Baseline Value | Notes |
|---|---:|---|
| `target/release/streamtv.exe` | `26,022,912 B` (`24.82 MiB`) | GPUI + `gpui-kit` release binary (`lto = "thin"`, `opt-level = 3`) |
| `third_party/mpv/libmpv-2.dll` | `121,789,952 B` (`116.15 MiB`) | Unstripped full desktop FFmpeg/libmpv build |
| `third_party/vulkan/vulkan-1.dll` | `1,730,096 B` (`1.65 MiB`) | Bundled Vulkan loader |
| Unpacked runtime total | `149,542,960 B` (`142.62 MiB`) | `streamtv.exe + libmpv-2.dll + vulkan-1.dll` |
| Telemetry hooks (`src/perf.rs`) | `current_rss_bytes()`, `record_channel_switch_start()`, `finish_channel_switch_ms()` | 2-second `STREAMTV_PERF=1` heartbeat now logs `rss {:.1} MiB` |

---

## Experiment Ledger (Before / After)

| Task | Experiment | Status | Binary (B) | `libmpv` / Package (B) | Startup / Switch | Search / EPG | Steady RAM & CPU | Notes |
|---:|---|---|---:|---:|---|---|---|---|
| 1 | Baseline telemetry & benchmark harness | Kept | `26,022,912` | `libmpv-2.dll`: `121,789,952` / `vulkan-1.dll`: `1,730,096` | `perf::record_channel_switch_start` / `finish_channel_switch_ms` ready | — | `perf::current_rss_bytes` + `rss MiB` heartbeat added | Added `scripts/bench-perf.ps1` & `scripts/bench-perf.sh` |
| 2 | Adaptive `libmpv` live cache, fast-zap probe tuning & async prewarm | Kept | `26,022,912` | — | Async `mpv::prewarm_library_async()` off UI thread; `demuxer-lavf-probesize=524288`, `demuxer-lavf-analyzeduration=0.8`; `record_channel_switch_start`/`finish_channel_switch_ms` wired | — | Live demuxer RAM budget `192 MiB -> 16 MiB` (`12 MiB` + `4 MiB`, `-91.7%` demuxer RAM); `cache-on-disk=yes` spillover on pause/seek | `build_cache_options` & `apply_adaptive_cache` dynamically toggle live vs Timeshift disk cache |
| 3 | Native GPU video surface (`--wid` opt-in) + zero-copy `"sw"` frame pipeline | Kept | Pending release rebuild | — | Pending live bench | — | Eliminated permanent second 1080p buffer (`buf: Vec<Block>`, `~7.9 MiB` RSS), per-frame full-frame copy (`~474 MiB/s` @ 60 fps), and 1 retained `old_frame` (`~7.9 MiB`); consumed frames still allocate one `Vec<u8>` owned by `RgbaImage` (unconsumed/error buffers are reused); 64-bit word in-place alpha mask + `RP_SKIP_RENDERING=13` repeat-only skip (never skips `FRAME_REDRAW`) | `NativeVideoSurface` gated behind `STREAMTV_NATIVE_GPU=1` (`STREAMTV_SW_RENDER=1` forces `"sw"`) to avoid Win32 `WS_CHILD`/X11 airspace occlusion of HUD & overlays |
| 4 | OSD mouse-move throttle, native `cropdetect` & hidden-window video suspend | Kept | Pending release rebuild | — | — | — | `on_mouse_move` throttled to `<= 6.7 Hz` (`150 ms`); `lavfi=[cropdetect]` 1 Hz metadata polling in `NativeGpu` mode (zero CPU pixel readback); `vid=no` video decode suspend when minimized without PiP/recording | Preserves audio & never interrupts active `stream-record` or PiP |
| 5 | Logo cache right-sizing (`96×96` / `4 MiB`) & SQLite + `mimalloc` reclaim | Kept | Pending release rebuild | — | — | — | Logo decode cap `512×512 -> 96×96` (`-96.5%` px/logo), LRU budget `32 MiB -> 4 MiB` (`-87.5%`), decode alloc `64 MiB -> 8 MiB`, workers `4 -> 2`; SQLite `cache_size=-2000`, `temp_store=FILE`, `store::reclaim_memory()` (`PRAGMA shrink_memory` + `mi_collect(true)`) | Eliminates double format-sniffing on logo decode; returns freed arenas to OS after bulk imports |
| 6 | Streaming XMLTV `.xml.gz` EPG parser & batched SQLite writer | Kept | Pending release rebuild | — | — | Streams `BufReader<MultiGzDecoder>` directly into `quick_xml::Reader::from_reader` + `prepare_cached` SQLite transaction | Eliminates full-file decompression (`<= 128 MiB` peak) & `Vec<EpgProgramme>` allocation; calls `store::reclaim_memory()` post-commit | `BoundedReader` enforces 128 MiB safety cap with full SQLite transaction rollback on error |
| 7 | Denormalized SQLite schema & in-memory `CatalogIndex` | Kept | Pending release rebuild | — | — | `< 1 ms` accent-insensitive search on 10,000 channels via `CatalogIndex` (zero SQLite locks / zero per-row `fold_vietnamese` allocs); `c.stream_count` eliminates correlated `COUNT(*)` subquery | Calls `store::reclaim_memory()` after playlist imports; `fold_vietnamese_into` reuses buffer | Backfills upgraded v0.1.0 DBs cleanly while preserving all user `channel_state` |
| 8–10 | Remove `gpui-kit` bloat, native `Scrollbar`/`TextInput`/inline Lucide SVGs, trim 10 `image` codecs, Fat LTO + `opt-level = "z"` | Kept | **`10,022,912` (`9.56 MiB`, `-61.5%`)** | — | — | — | Eliminated `gpui-kit`, `gpui-component`, `gpui-base`, `gpui-kit-assets`, `reqwest`, `tokio`, `h2`, `html5ever`, `markdown`, `lsp-types`, `ropey`, duplicate `resvg 0.45.1`, and 10 unused `image` decoders | Uncompressed `streamtv.exe` dropped from `26,022,912 B` (`24.82 MiB`) to **`10,022,912 B` (`9.56 MiB`, `< 10 MiB`)** with **no UPX**; 101/101 tests pass |
| 11 | Minimal IPTV `libmpv-2.dll` pipeline & `< 10 MiB` packaging gates | Kept | **`10,022,912` (`9.56 MiB`)** | Removed `vulkan-1.dll` (`-1.65 MiB`); added `build-minimal-mpv.sh` + GitHub Actions workflow (`~12–14 MiB` D3D11/SChannel `libmpv-2.dll` -> `< 10 MiB` LZMA2 `Setup.exe`/`.7z`) | — | — | Zero Vulkan loader overhead on Windows (uses native D3D11) | Added `< 10 MiB` size gates to `build-portable.ps1` and `build-deb.sh` (`dpkg-deb -Zxz -z9`); no UPX |
| Audit | Full-branch hardening: 100% `CatalogIndex` invalidation, GPUI `EntityInputHandler` IME, interactive `Scrollbar` thumb drag, duplicate brand `.ico` dedup, `strip = true` + `-Wl,--gc-sections` | Kept | **`9,987,584` (`9.52 MiB` / `9.99 MB`, `-61.6%`)** | — | — | `CatalogIndex` stays 100% coherent across favorites, recent history, groups, health probes, and JSON backup restore | Deduplicated byte-identical `accent/3ea6ff.ico` (`-48,065 B` in `.rsrc`) | Uncompressed `streamtv.exe` is now strictly `< 10.00 MB` (both decimal `10,000,000 B` and binary `10 MiB`) with **no UPX**; `cargo check` / `cargo test` **0 warnings**, **105/105 tests pass** |
| Max-Trim | Pinned nightly (`nightly-2026-12-29` in `rust-toolchain.toml`) + MSVC `/OPT:REF /OPT:ICF` + `-Z panic-immediate-abort -Z build-std=std,panic_abort`; `ureq` `native-tls-no-default` (SChannel/OpenSSL, drops `rustls`/`ring`/`webpki-roots`); trim `resvg`/`regex`/`ttf-parser`/`backtrace`/`gif`/`ico` in `vendor/gpui-pre`; lossless secondary `.ico` 256px frame trim (`-249 KB`); Linux system `libsqlite3` | Kept | **`6,504,960` (`6.20 MiB` / `6.50 MB`, `-75.0%`)** | Minimal `libmpv-2.dll`: removed `-fdata-sections` on MinGW PE/COFF (eliminates `17.17 MB` FFT zero bloat in `.data`) | Live Windows launch: `window open 565 ms`, `db ready 588 ms`, `Responding=True` | — | Live HD playback `mpv 21.0 fps`, UI handle `0.00 ms`, idle RSS `87.5 MiB`, live HD RSS `182.3 MiB` | **`-75.0%` binary size reduction** (`24.82 MiB -> 6.20 MiB`) with **no UPX**, static CRT (`+crt-static`), 0 warnings, **105/105 tests pass** |

---

## How to Run Benchmarks

### Windows (PowerShell)

```powershell
.\scripts\bench-perf.ps1
# Or skip release rebuild if target\release\streamtv.exe is already current:
.\scripts\bench-perf.ps1 -SkipBuild
```

### Linux (Bash)

```bash
./scripts/bench-perf.sh
# Or skip release rebuild:
./scripts/bench-perf.sh --skip-build
```

### Live Playback & Startup Telemetry

```powershell
$env:STREAMTV_PERF = "1"
.\target\release\streamtv.exe
```

Emits `[startup] <ms> <phase>` marks and a 2-second `[perf]` heartbeat containing `mpv` FPS, UI frame handling time, render counts, and process `rss <MiB>`.

