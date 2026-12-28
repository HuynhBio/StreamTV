# StreamTV Performance Audit (`Rust + GPUI`)

Read-only performance audit focused on startup latency and runtime hardware usage (CPU, GPU, RAM). No source code was modified.

---

## Executive Summary

StreamTV already avoids several common Rust desktop pitfalls (zero `tokio` runtime bloat, `uniform_list` used for the main TV channel list and IPTV-Org catalog, bounded 32 MiB image LRU cache, and lazy `libmpv` initialization). However, there are **4 High-severity** and **9 Medium/Low-severity** bottlenecks that measurably impact cold-start latency, 60 fps playback CPU/GPU usage, and scrolling on large playlists/EPG feeds.

---

## 1. Startup Blockers (Before / During `cx.open_window(...)`)

| # | Severity | Location | Finding | Expected Impact | Minimal Fix |
|---|----------|----------|---------|-----------------|-------------|
| 1.1 | **High** | [src/main.rs:108-109](file:///f:/Git/StreamTV/src/main.rs#L108-L109), [src/store.rs:840-843](file:///f:/Git/StreamTV/src/store.rs#L840-L843) | `store::init()` synchronously opens SQLite (`Connection::open`), runs `migrate_schema(&conn)`, reads `settings.json`, and parses JSON **before** `gpui_kit::application().run(...)` and `open_window(...)`. | **+15–80 ms** cold-start delay (worse on HDD/OneDrive or large WAL recovery). | Keep only minimal `settings.json` read (for window bounds/preset) before `open_window(...)`; move `db()` open + `iptv::store::migrate_schema` onto `cx.background_executor()` right after window creation. |
| 1.2 | **High** | [src/ui/pages/tv.rs:88-122](file:///f:/Git/StreamTV/src/ui/pages/tv.rs#L88-L122), [src/ui/app.rs:978-979](file:///f:/Git/StreamTV/src/ui/app.rs#L978-L979) | Inside `open_window` callback, `AppView::new` synchronously constructs `TvSidebar::new` → `sidebar.reload(cx)`, which runs **5 synchronous SQLite queries** (`list_sources`, `list_groups`, `list_favorite_lists`, `query_channels`, `epg::current_programmes_map`) on the UI thread before the first frame paints. | **+30–250 ms** time-to-first-paint on large playlists (5k–20k channels) + EPG tables. | Initialize `TvSidebar` with empty `Arc::new(Vec::new())` and dispatch `reload` via `cx.spawn` + `cx.background_executor()`, updating `self.channels` / `self.epg_now` and calling `cx.notify()` when ready. |
| 1.3 | **Medium** | [src/main.rs:119-135](file:///f:/Git/StreamTV/src/main.rs#L119-L135), [src/main.rs:153](file:///f:/Git/StreamTV/src/main.rs#L153) | `ui::apply_theme(None, cx)` is called before `open_window`, and `ui::apply_theme(Some(window), cx)` is called again inside `open_window` — duplicating `settings_snapshot()`, `Pal::new()`, and `gpui_kit::component::Theme::change()` on startup. Also `main.rs:130` still reads legacy `s.custom_colors` instead of `s.effective_custom_colors()`. | Redundant theme/font-scale recalculation (~2–5 ms) and stale custom colors on initial frame. | Remove the redundant `init_pal` / `apply_theme(None, cx)` pass before `open_window` (or call `apply_theme` once with `effective_custom_colors()`). |
| 1.4 | **Low** | [src/main.rs:28-30](file:///f:/Git/StreamTV/src/main.rs#L28-L30) | `saved_window_placement(cx)` calls `store::kv_get("window")` (synchronous SQLite `SELECT`) right before `open_window`. | Forces SQLite open before window creation even if 1.1 is deferred. | Store window geometry in `settings.json` (or a tiny dedicated `window.json`) so `open_window` needs zero SQLite access. |

---

## 2. Async Runtime & Threading Overhead

| # | Severity | Location | Finding | Expected Impact | Minimal Fix |
|---|----------|----------|---------|-----------------|-------------|
| 2.1 | **Good (No Issue)** | [Cargo.toml](file:///f:/Git/StreamTV/Cargo.toml) | **Zero `tokio` dependency.** The project uses GPUI's native executors + `futures::channel::oneshot` + `ureq` (sync HTTP) + `zbus` with `async-io` on Linux. | Saves ~2–4 MB binary size and avoids duplicate async runtime threads. | Keep `tokio` out of `Cargo.toml`. |
| 2.2 | **High** | [src/ui/mod.rs:472-485](file:///f:/Git/StreamTV/src/ui/mod.rs#L472-L485) | `ui::try_blocking` / `ui::blocking` spawns a **brand-new OS thread** (`std::thread::Builder::new().spawn(...)`) on every single invocation (including the 5-second recording scheduler ticker in `app.rs:1058`, every EPG/health/backup task, etc.). | Repeated OS thread creation/teardown overhead (~0.2–1 ms + stack reservation per call) and unbounded concurrent threads under burst load. | Replace `std::thread::Builder::new().spawn` with `cx.background_executor().spawn(...)` (or a bounded `OnceLock` worker pool for contexts without `&App`). |
| 2.3 | **Low** | [src/ui/mod.rs:514-540](file:///f:/Git/StreamTV/src/ui/mod.rs#L514-L540), [src/ui/image_cache.rs:110-125](file:///f:/Git/StreamTV/src/ui/image_cache.rs#L110-L125) | Two separate permanent background OS thread pools exist for image fetching: `streamtv-http-0..3` (4 threads in `UreqHttp`) and `streamtv-img-0..5` (6 threads in `image_cache.rs`), totaling 10 idle threads. | ~10–20 MB reserved virtual stack memory and extra thread contention during logo bursts. | Route `UreqHttp` through `image_cache`'s bounded pool or `cx.background_executor()`, capping total image workers to `4` (or `min(4, available_parallelism)`). |

---

## 3. Render & GPU Bottlenecks

### 3.1 Broad `cx.notify()` / `cx.refresh_windows()` Calls

| # | Severity | Location | Finding | Expected Impact | Minimal Fix |
|---|----------|----------|---------|-----------------|-------------|
| 3.1 | **High** | [src/player/controller.rs:616-638](file:///f:/Git/StreamTV/src/player/controller.rs#L616-L638), [src/ui/app.rs:1022-1039](file:///f:/Git/StreamTV/src/ui/app.rs#L1022-L1039), [src/ui/pages/tv.rs:60-71](file:///f:/Git/StreamTV/src/ui/pages/tv.rs#L60-L71) | `MpvEvent::Frame` calls `cx.notify()` on `Player` at **30–60 fps**. Every video frame wakes **all** `cx.observe(&pl, ...)` subscribers (`AppView`, `TvSidebar`, `TvEpgPanel`, `PlayerView`) — running `String` clones in `AppView`/`TvSidebar` observers and rebuilding the entire `PlayerView` HUD/overlay element tree 60 times/sec even when only the video texture changed. | High steady-state CPU usage during playback (UI tree rebuild + layout + diff at 60 Hz). | Split video frame state into a dedicated lightweight `Entity<VideoFrame>` (or `Arc<Mutex<Option<Arc<RenderImage>>>>` painted via a minimal `VideoCanvas` view) so 60 fps frames notify **only** the video surface, not `Player` metadata observers or HUD controls. |
| 3.2 | **Medium** | [src/player/controller.rs:620-623](file:///f:/Git/StreamTV/src/player/controller.rs#L620-L623) | `aspect::detect_bars(&vf.data, vf.width, vf.height)` runs **synchronously on the UI main thread** inside `MpvEvent::Frame` whenever `aspect_mode == "auto"`, scanning raw RGBA pixels on every frame at 60 fps. | Frame-time spikes on the main thread during 1080p/4K playback; causes UI jank. | Move `detect_bars` into the mpv render/capture background thread (before sending `MpvEvent::Frame`) and throttle it to ~2–4 Hz (every 15th frame). |
| 3.3 | **Medium** | [src/ui/pages/settings.rs](file:///f:/Git/StreamTV/src/ui/pages/settings.rs) (38 calls), [src/ui/app.rs](file:///f:/Git/StreamTV/src/ui/app.rs) (10 calls), [src/ui/image_cache.rs:335](file:///f:/Git/StreamTV/src/ui/image_cache.rs#L335), [src/ui/mod.rs:634,641](file:///f:/Git/StreamTV/src/ui/mod.rs#L634) | `cx.refresh_windows()` is called **60+ times** across the codebase for localized state changes (e.g., toggling a single setting, toast expiration, image cache eviction, toggling PiP/player options). | Forces full re-render + re-layout of **every open window** (Main + PiP + Preview) instead of only the affected entity. | Replace `cx.refresh_windows()` with `cx.notify()` on the specific entity (keep `cx.refresh_windows()` only for global theme/scale/language changes). |

### 3.2 Non-Virtualized Dynamic Lists (`.children(...)`)

| # | Severity | Location | Finding | Expected Impact | Minimal Fix |
|---|----------|----------|---------|-----------------|-------------|
| 3.4 | **High** | [src/ui/pages/epg.rs:1504,1558,1756,2479,2720,2824,3141,3400,3484](file:///f:/Git/StreamTV/src/ui/pages/epg.rs#L1504), [src/ui/pages/epg_panel.rs:1198](file:///f:/Git/StreamTV/src/ui/pages/epg_panel.rs#L1198) | Multiple unbounded/large dynamic lists use `.children(...)` instead of `uniform_list` / `list`: EPG channel list (`take(250)`), EPG search results, full channel schedule (`selected_schedule` / `epg_panel.rs:1198`), all groups (`all_groups`), group channel members (`selected_group_channels`), favorite list channels (`selected_list_channels`), and add-channel candidates (`group_add_candidates`, `edit_candidates`). | Layout & GPU quad explosion (hundreds–thousands of GPUI elements constructed every render) causing stutter when opening EPG/Channel Manager or scrolling on large playlists. | Convert fixed-height rows (`selected_group_channels`, `selected_list_channels`, `channels`, `group_add_candidates`, `edit_candidates`) to `uniform_list`, and variable-height programme cards (`selected_schedule`, `epg_panel.rs:1198`) to GPUI `list`. |
| 3.5 | **Medium** | [src/ui/pages/tv.rs:427](file:///f:/Git/StreamTV/src/ui/pages/tv.rs#L427), [src/ui/pages/sources.rs:1020,1073,2320](file:///f:/Git/StreamTV/src/ui/pages/sources.rs#L1020) | Group dropdown (`self.groups` in `tv.rs:427`), IPTV-Org country/category filter chips (`sources.rs:1020,1073`, 200+ countries), and playlist cards (`sources.rs:2320`) use `.children(...)`. | Noticeable lag when opening the group dropdown on playlists with 100+ groups or opening the IPTV-Org filter drawer. | Virtualize `self.groups` in `tv.rs` with `uniform_list` when `groups.len() > 40`, and cap/filter country chips in `sources.rs` (or paginate/search). |

### 3.3 Per-Frame Allocations & GPU Layer Cost

| # | Severity | Location | Finding | Expected Impact | Minimal Fix |
|---|----------|----------|---------|-----------------|-------------|
| 3.6 | **Medium** | [src/ui/pages/tv.rs:530-535](file:///f:/Git/StreamTV/src/ui/pages/tv.rs#L530-L535), [src/ui/pages/sources.rs:1190-1200](file:///f:/Git/StreamTV/src/ui/pages/sources.rs#L1190-L1200), [src/player/view.rs:162](file:///f:/Git/StreamTV/src/player/view.rs#L162) | Inside `uniform_list` item closures and `PlayerView::render`: full `ChannelRecord` structs (`ch.clone()`, containing 10+ heap `String`s) are cloned per visible row on every render to capture in `on_click`, plus `format!("ch-row-{}", ch.id)` / `format!("ch-grp-{}", ch.id)` allocations and `epg::lookup_in_map` per row. | Unnecessary heap churn (hundreds of `String` allocations per scroll frame and per 60 fps `PlayerView` frame). | Capture `(channels.clone(), idx)` (cheap `Arc` clone + `usize`) inside `on_click` instead of cloning `ChannelRecord` eagerly during render; use numeric `ElementId::Integer` or `("ch-row", ch.id)` tuple IDs instead of `format!`. |
| 3.7 | **Low** | [src/ui/app.rs:678,868,926,2473,3045,3147](file:///f:/Git/StreamTV/src/ui/app.rs#L678), [src/player/view.rs:810,941,1031](file:///f:/Git/StreamTV/src/player/view.rs#L810) | Multiple stacked `.shadow_xl()` / `.shadow_lg()` layers on floating panels (`Flat Glass`), HUD, miniplayer, and toasts rendered over a `WindowBackgroundAppearance::Transparent` swapchain and 60 fps video canvas. | Extra GPU fragment shader overdraw on integrated GPUs (Intel UHD / AMD Vega) in `Flat Glass` mode during 60 fps playback. | Keep `.shadow_lg()` on popups/modals/miniplayer, but use a lighter `.shadow_md()` (or crisp `border_strong` only) on static floating panes in `Flat Glass` when video is playing. |

---

## 4. Memory & Build Config

| # | Severity | Location | Finding | Expected Impact | Minimal Fix |
|---|----------|----------|---------|-----------------|-------------|
| 4.1 | **Medium** | [src/iptv/store.rs](file:///f:/Git/StreamTV/src/iptv/store.rs), [src/iptv/epg.rs](file:///f:/Git/StreamTV/src/iptv/epg.rs) | Hot UI data structs (`ChannelRecord`, `EpgProgramme`, `SourceRecord`) store `String` fields (`name`, `group_name`, `channel_key`, `logo`, `title`, `description`) that are cloned into GPUI elements (`.child(ch.name.clone())`) on every render. | Repeated heap allocations and higher peak RAM on large 10k+ channel / 100k+ EPG programme datasets. | Convert read-mostly display fields (`name`, `group_name`, `logo`, `title`) to `SharedString` (or `Arc<str>`) so passing to `.child(...)` is an $O(1)$ atomic refcount bump. |
| 4.2 | **Medium** | [Cargo.toml:44-46](file:///f:/Git/StreamTV/Cargo.toml#L44-L46) | `[profile.release]` only sets `opt-level = 3` and `lto = "thin"`. Missing `codegen-units = 1`, `strip = "symbols"`, and `panic = "abort"`. | Larger release binary (~15–25% larger), missed cross-CGU inlining in hot render/parser loops, and extra unwinding tables in RAM. | Update `[profile.release]` to:<br>`opt-level = 3`<br>`lto = "thin"` (or `"fat"` for CI releases)<br>`codegen-units = 1`<br>`panic = "abort"`<br>`strip = "symbols"` |
| 4.3 | **Low** | [Cargo.toml](file:///f:/Git/StreamTV/Cargo.toml), [src/main.rs](file:///f:/Git/StreamTV/src/main.rs) | Uses the default OS heap allocator (Windows `HeapAlloc` / glibc `malloc`). Under GPUI's high-frequency short-lived element allocations + 60 fps RGBA `Vec<u8>` frame buffers, the Windows system allocator shows higher lock contention and fragmentation. | **5–15% lower CPU/RAM overhead** during scrolling and 60 fps frame turnover. | Add `mimalloc = { version = "0.1", default-features = false }` and set `#[global_allocator] static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;` in `src/main.rs` (note: keep `libmpv` FFI buffers allocated via `libmpv`'s own allocator as already done). |

---

## Recommended Fix Priority

1. **P0 (Biggest win for playback CPU & startup)**:
   - **3.1 + 3.2**: Decouple 60 fps `VideoFrame` from `Player` metadata `cx.notify()` and offload `aspect::detect_bars` off the UI thread.
   - **1.1 + 1.2**: Defer SQLite init + `TvSidebar::reload` to `cx.background_executor()` after `open_window(...)`.
2. **P1 (UI responsiveness on large playlists/EPG)**:
   - **3.4**: Virtualize dynamic lists in `epg.rs` and `epg_panel.rs` with `uniform_list` / `list`.
   - **2.2**: Replace per-call `std::thread::spawn` in `ui::try_blocking` with `cx.background_executor()` / bounded pool.
   - **3.3**: Scope `cx.refresh_windows()` down to `cx.notify()` for local state changes.
3. **P2 (Memory & binary efficiency)**:
   - **3.6 + 4.1**: Eliminate `ChannelRecord::clone()` in `uniform_list` render closures and adopt `SharedString` for hot display strings.
   - **4.2 + 4.3**: Tune `[profile.release]` and add `mimalloc`.

