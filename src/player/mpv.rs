//! Minimal dynamic binding to libmpv (client API + software render API).
//! `libmpv-2.dll` (Windows) / `libmpv.so.2` (Linux) is loaded at runtime so no import library is required.
#![allow(non_camel_case_types)]
use anyhow::{Result, anyhow};
use libloading::Library;
use parking_lot::{Condvar, Mutex};
use std::error::Error;
use std::ffi::{CStr, CString, c_char, c_int, c_ulong, c_void};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

type mpv_handle = c_void;
type mpv_render_context = c_void;

#[repr(C)]
struct mpv_render_param {
    kind: c_int,
    data: *mut c_void,
}

#[repr(C)]
struct mpv_event {
    event_id: c_int,
    error: c_int,
    reply_userdata: u64,
    data: *mut c_void,
}

#[repr(C)]
struct mpv_event_property {
    name: *const c_char,
    format: c_int,
    data: *mut c_void,
}

#[repr(C)]
struct mpv_event_end_file {
    reason: c_int,
    error: c_int,
}

const MPV_FORMAT_STRING: c_int = 1;
const MPV_FORMAT_FLAG: c_int = 3;
const MPV_FORMAT_INT64: c_int = 4;
const MPV_FORMAT_DOUBLE: c_int = 5;
const MPV_FORMAT_NODE: c_int = 6;
const MPV_FORMAT_NODE_ARRAY: c_int = 7;
const MPV_FORMAT_NODE_MAP: c_int = 8;

#[repr(C)]
struct Node {
    value: NodeValue,
    format: c_int,
}

#[repr(C)]
union NodeValue {
    string: *const c_char,
    number: f64,
    integer: i64,
    list: *const NodeList,
}

#[repr(C)]
struct NodeList {
    num: c_int,
    values: *const Node,
    keys: *const *const c_char,
}

impl Node {
    unsafe fn entries(&self, format: c_int) -> Option<(&NodeList, &[Node])> {
        if self.format != format {
            return None;
        }
        // SAFETY: Caller verified `self.format` is an array or map node so `self.value.list` is active.
        let list = unsafe { self.value.list.as_ref()? };
        let values = if list.num <= 0 || list.values.is_null() {
            &[]
        } else {
            // SAFETY: `list.values` is non-null and `list.num > 0` items are owned by libmpv.
            unsafe { std::slice::from_raw_parts(list.values, list.num as usize) }
        };
        Some((list, values))
    }

    unsafe fn field(&self, key: &[u8]) -> Option<&Node> {
        let (list, values) = unsafe { self.entries(MPV_FORMAT_NODE_MAP)? };
        if list.keys.is_null() {
            return None;
        }
        values.iter().enumerate().find_map(|(i, value)| {
            // SAFETY: `list.keys` has `list.num` entries parallel to `values`.
            let key_ptr = unsafe { *list.keys.add(i) };
            if key_ptr.is_null() {
                return None;
            }
            let name = unsafe { CStr::from_ptr(key_ptr) };
            (name.to_bytes() == key).then_some(value)
        })
    }

    fn number(&self) -> Option<f64> {
        if self.format == MPV_FORMAT_DOUBLE {
            // SAFETY: `self.format == MPV_FORMAT_DOUBLE` guarantees `self.value.number` is initialized.
            Some(unsafe { self.value.number })
        } else {
            None
        }
    }

    unsafe fn cache_state(&self) -> Option<PropValue> {
        let ranges = unsafe { self.field(b"seekable-ranges")? };
        let (_, ranges) = unsafe { ranges.entries(MPV_FORMAT_NODE_ARRAY)? };
        let ranges = ranges
            .iter()
            .filter_map(|entry| {
                let start = unsafe { entry.field(b"start")? }.number()?;
                let end = unsafe { entry.field(b"end")? }.number()?;
                (start.is_finite() && end.is_finite() && end > start).then_some((start, end))
            })
            .collect();
        let disk_bytes = unsafe { self.field(b"file-cache-bytes") }
            .filter(|n| n.format == MPV_FORMAT_INT64)
            .and_then(|n| u64::try_from(unsafe { n.value.integer }).ok())
            .unwrap_or(0);
        Some(PropValue::Cache { ranges, disk_bytes })
    }
}

const EV_SHUTDOWN: c_int = 1;
const EV_END_FILE: c_int = 7;
const EV_FILE_LOADED: c_int = 8;
const EV_PLAYBACK_RESTART: c_int = 21;
const EV_PROPERTY_CHANGE: c_int = 22;

const RP_API_TYPE: c_int = 1;
const RP_NEXT_FRAME_INFO: c_int = 11;
const RP_BLOCK_FOR_TARGET_TIME: c_int = 12;
const RP_SKIP_RENDERING: c_int = 13;
const RP_SW_SIZE: c_int = 17;
const RP_SW_FORMAT: c_int = 18;
const RP_SW_STRIDE: c_int = 19;
const RP_SW_POINTER: c_int = 20;
const RENDER_UPDATE_FRAME: u64 = 1;
const FRAME_PRESENT: u64 = 1;
const FRAME_REDRAW: u64 = 2;
const FRAME_REPEAT: u64 = 4;

#[repr(C)]
#[derive(Default)]
struct RenderFrameInfo {
    flags: u64,
    target_time: i64,
}

struct Fns {
    create: unsafe extern "C" fn() -> *mut mpv_handle,
    initialize: unsafe extern "C" fn(*mut mpv_handle) -> c_int,
    terminate_destroy: unsafe extern "C" fn(*mut mpv_handle),
    set_option_string: unsafe extern "C" fn(*mut mpv_handle, *const c_char, *const c_char) -> c_int,
    set_property_async:
        unsafe extern "C" fn(*mut mpv_handle, u64, *const c_char, c_int, *mut c_void) -> c_int,
    get_property: unsafe extern "C" fn(*mut mpv_handle, *const c_char, c_int, *mut c_void) -> c_int,
    command: unsafe extern "C" fn(*mut mpv_handle, *mut *const c_char) -> c_int,
    command_async: unsafe extern "C" fn(*mut mpv_handle, u64, *mut *const c_char) -> c_int,
    observe_property: unsafe extern "C" fn(*mut mpv_handle, u64, *const c_char, c_int) -> c_int,
    wait_event: unsafe extern "C" fn(*mut mpv_handle, f64) -> *mut mpv_event,
    wakeup: unsafe extern "C" fn(*mut mpv_handle),
    free: unsafe extern "C" fn(*mut c_void),
    error_string: unsafe extern "C" fn(c_int) -> *const c_char,
    rc_create:
        unsafe extern "C" fn(*mut *mut mpv_render_context, *mut mpv_handle, *mut mpv_render_param) -> c_int,
    rc_set_update_callback: unsafe extern "C" fn(
        *mut mpv_render_context,
        Option<unsafe extern "C" fn(*mut c_void)>,
        *mut c_void,
    ),
    rc_update: unsafe extern "C" fn(*mut mpv_render_context) -> u64,
    rc_get_info: unsafe extern "C" fn(*mut mpv_render_context, mpv_render_param) -> c_int,
    rc_render: unsafe extern "C" fn(*mut mpv_render_context, *mut mpv_render_param) -> c_int,
    rc_free: unsafe extern "C" fn(*mut mpv_render_context),
    client_api_version: unsafe extern "C" fn() -> c_ulong,
}

#[cfg(windows)]
const LIBRARY_NAMES: &[&str] = &["libmpv-2.dll", "mpv-2.dll"];
#[cfg(not(windows))]
const LIBRARY_NAMES: &[&str] = &["libmpv.so.2", "libmpv.so.1", "libmpv.so"];

#[cfg(windows)]
pub(super) const MISSING_WINDOWS_MPV: &str =
    "libmpv-2.dll is missing. Extract the entire Windows ZIP before opening streamtv.exe, or place libmpv-2.dll in third_party/mpv/.";

#[cfg(target_os = "linux")]
fn linux_candidates(exe_dir: Option<&std::path::Path>) -> Vec<PathBuf> {
    let bundled = |name: &str| {
        exe_dir
            .map(|d| d.join("../lib").join(name))
            .filter(|p| p.is_file())
    };
    let [so2, so1, bare] = LIBRARY_NAMES else {
        unreachable!()
    };
    let mut c = Vec::new();
    if let Some(p) = bundled(so2) {
        c.push(p);
    }
    c.push(PathBuf::from(so2));
    if let Some(p) = bundled(so1) {
        c.push(p);
    }
    c.push(PathBuf::from(so1));
    c.push(PathBuf::from(bare));
    c
}

fn lib() -> Result<&'static (Library, Fns)> {
    static LIB: std::sync::OnceLock<Result<(Library, Fns), String>> = std::sync::OnceLock::new();
    LIB.get_or_init(|| {
        #[cfg(windows)]
        unsafe {
            preload_vulkan_loader();
        }
        #[cfg(any(windows, target_os = "linux"))]
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|e| e.parent().map(|d| d.to_path_buf()));
        #[cfg(target_os = "linux")]
        let candidates = linux_candidates(exe_dir.as_deref());
        #[cfg(not(target_os = "linux"))]
        let mut candidates = Vec::new();
        #[cfg(windows)]
        {
            if let Some(d) = &exe_dir {
                candidates.extend(LIBRARY_NAMES.iter().map(|name| d.join(name)));
                // Also probe `third_party/mpv/` relative to the executable (e.g. `target/release/`
                // or `target/<triple>/release/`) without embedding build-machine paths in release builds.
                for rel in [
                    "third_party/mpv",
                    "../../third_party/mpv",
                    "../../../third_party/mpv",
                ] {
                    let dir = d.join(rel);
                    candidates.extend(LIBRARY_NAMES.iter().map(|name| dir.join(name)));
                }
            }
            #[cfg(debug_assertions)]
            candidates.push(PathBuf::from(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/third_party/mpv/libmpv-2.dll"
            )));
            if let Some(sys_root) = std::env::var_os("SystemRoot") {
                let sys32 = PathBuf::from(sys_root).join("System32");
                candidates.extend(LIBRARY_NAMES.iter().map(|name| sys32.join(name)));
            }
            if let Some(pf) = std::env::var_os("ProgramFiles") {
                let mpv_dir = PathBuf::from(pf).join("mpv");
                candidates.extend(LIBRARY_NAMES.iter().map(|name| mpv_dir.join(name)));
            }
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        candidates.extend(LIBRARY_NAMES.iter().map(PathBuf::from));
        open_library(candidates)
    })
    .as_ref()
    .map_err(|e| anyhow!("{e}"))
}

fn open_library(candidates: impl IntoIterator<Item = PathBuf>) -> Result<(Library, Fns), String> {
    // SAFETY: Loading libmpv symbols from trusted paths only.
    unsafe {
        let mut last_err = String::from("libmpv not found");
        let mut first_real_err: Option<String> = None;
        for c in candidates {
            match Library::new(&c) {
                Ok(l) => {
                    macro_rules! sym {
                        ($n:literal) => {
                            *l.get(concat!($n, "\0").as_bytes())
                                .map_err(|e| e.to_string())?
                        };
                    }
                    let fns = Fns {
                        create: sym!("mpv_create"),
                        initialize: sym!("mpv_initialize"),
                        terminate_destroy: sym!("mpv_terminate_destroy"),
                        set_option_string: sym!("mpv_set_option_string"),
                        set_property_async: sym!("mpv_set_property_async"),
                        get_property: sym!("mpv_get_property"),
                        command: sym!("mpv_command"),
                        command_async: sym!("mpv_command_async"),
                        observe_property: sym!("mpv_observe_property"),
                        wait_event: sym!("mpv_wait_event"),
                        wakeup: sym!("mpv_wakeup"),
                        free: sym!("mpv_free"),
                        error_string: sym!("mpv_error_string"),
                        rc_create: sym!("mpv_render_context_create"),
                        rc_set_update_callback: sym!("mpv_render_context_set_update_callback"),
                        rc_update: sym!("mpv_render_context_update"),
                        rc_get_info: sym!("mpv_render_context_get_info"),
                        rc_render: sym!("mpv_render_context_render"),
                        rc_free: sym!("mpv_render_context_free"),
                        client_api_version: sym!("mpv_client_api_version"),
                    };
                    if crate::perf::on() {
                        let v = (fns.client_api_version)();
                        eprintln!(
                            "[mpv] loaded {} (client API {}.{})",
                            c.display(),
                            v >> 16,
                            v & 0xffff
                        );
                    }
                    return Ok((l, fns));
                }
                Err(e) => {
                    last_err = match e.source() {
                        Some(source) => format!("{} ({e}, {source})", c.display()),
                        None => format!("{} ({e})", c.display()),
                    };
                    if first_real_err.is_none() && c.is_absolute() && c.is_file() {
                        first_real_err = Some(last_err.clone());
                    }
                }
            }
        }
        #[cfg(windows)]
        if first_real_err.is_none() {
            return Err(MISSING_WINDOWS_MPV.into());
        }
        Err(first_real_err.unwrap_or(last_err))
    }
}

#[cfg(windows)]
unsafe fn preload_vulkan_loader() {
    use std::sync::atomic::{AtomicBool, Ordering};
    static DONE: AtomicBool = AtomicBool::new(false);
    if DONE.swap(true, Ordering::SeqCst) {
        return;
    }
    let sys = std::env::var_os("SystemRoot")
        .map(|r| PathBuf::from(r).join("System32").join("vulkan-1.dll"))
        .filter(|p| p.is_file());
    if sys.is_some() {
        return;
    }
    let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|d| d.to_path_buf()))
    else {
        return;
    };
    #[cfg_attr(not(debug_assertions), allow(unused_mut))]
    let mut candidates = vec![
        dir.join("vulkan").join("vulkan-1.dll"),
        dir.join("third_party").join("vulkan").join("vulkan-1.dll"),
        dir.join("../../third_party/vulkan/vulkan-1.dll"),
        dir.join("../../../third_party/vulkan/vulkan-1.dll"),
    ];
    #[cfg(debug_assertions)]
    candidates.push(PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/third_party/vulkan/vulkan-1.dll"
    )));
    for p in candidates {
        if p.is_file()
            && let Ok(l) = unsafe { Library::new(&p) }
        {
            std::mem::forget(l);
            return;
        }
    }
}

pub fn available() -> bool {
    lib().is_ok()
}

/// Pre-loads `libmpv` on a lightweight background thread at most once so the first
/// channel zap avoids synchronous DLL loading on the UI thread.
pub fn prewarm_library_async() {
    static STARTED: AtomicBool = AtomicBool::new(false);
    if STARTED.swap(true, Ordering::AcqRel) {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("mpv-prewarm".into())
        .spawn(|| {
            let _ = lib();
            crate::perf::mark("mpv prewarmed");
        });
}

#[derive(Clone, Debug)]
pub enum MpvEvent {
    FileLoaded,
    PlaybackRestart,
    EndFile {
        eof: bool,
        stopped: bool,
        error: Option<String>,
    },
    Prop(&'static str, PropValue),
    Frame,
    Shutdown,
}

#[derive(Clone, Debug)]
#[allow(dead_code)]
pub enum PropValue {
    Double(f64),
    Flag(bool),
    Str(String),
    Cache { ranges: Vec<(f64, f64)>, disk_bytes: u64 },
}

const OBSERVED: &[(&str, c_int)] = &[
    ("time-pos", MPV_FORMAT_DOUBLE),
    ("duration", MPV_FORMAT_DOUBLE),
    ("pause", MPV_FORMAT_FLAG),
    ("eof-reached", MPV_FORMAT_FLAG),
    ("paused-for-cache", MPV_FORMAT_FLAG),
    ("seeking", MPV_FORMAT_FLAG),
    ("demuxer-cache-time", MPV_FORMAT_DOUBLE),
    ("demuxer-cache-state", MPV_FORMAT_NODE),
    ("speed", MPV_FORMAT_DOUBLE),
    ("volume", MPV_FORMAT_DOUBLE),
    ("mute", MPV_FORMAT_FLAG),
    ("dwidth", MPV_FORMAT_DOUBLE),
    ("dheight", MPV_FORMAT_DOUBLE),
    ("container-fps", MPV_FORMAT_DOUBLE),
    ("core-idle", MPV_FORMAT_FLAG),
    ("sub-text", MPV_FORMAT_STRING),
];

#[cfg(windows)]
fn set_playback_awake(playing: bool) {
    const ES_CONTINUOUS: u32 = 0x8000_0000;
    const ES_SYSTEM_REQUIRED: u32 = 0x0000_0001;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetThreadExecutionState(flags: u32) -> u32;
    }

    let flags = ES_CONTINUOUS | if playing { ES_SYSTEM_REQUIRED } else { 0 };
    // SAFETY: Standard Win32 thread execution state call.
    unsafe { SetThreadExecutionState(flags) };
}

struct Handle(*mut mpv_handle);
// SAFETY: libmpv handles are thread-safe per libmpv documentation.
unsafe impl Send for Handle {}
unsafe impl Sync for Handle {}

struct RenderCtx {
    ptr: *mut mpv_render_context,
    cb_ctx: *const RenderShared,
}
// SAFETY: RenderCtx is owned exclusively by the dedicated mpv-render thread (or init cleanup).
unsafe impl Send for RenderCtx {}

impl RenderCtx {
    unsafe fn free_now(mut self, f: &Fns) {
        if !self.ptr.is_null() {
            // SAFETY: Detach update callback before freeing render context and reclaiming Arc.
            unsafe {
                (f.rc_set_update_callback)(self.ptr, None, std::ptr::null_mut());
                (f.rc_free)(self.ptr);
            }
            self.ptr = std::ptr::null_mut();
        }
        if !self.cb_ctx.is_null() {
            // SAFETY: Pointer came from `Arc::into_raw` when callback was registered, and callback is now detached.
            unsafe {
                drop(Arc::from_raw(self.cb_ctx));
            }
            self.cb_ctx = std::ptr::null();
        }
    }
}

impl Drop for RenderCtx {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            if let Ok((_, f)) = lib() {
                // SAFETY: Fallback cleanup if RenderCtx is dropped on an early error or unwind.
                unsafe {
                    (f.rc_set_update_callback)(self.ptr, None, std::ptr::null_mut());
                    (f.rc_free)(self.ptr);
                }
            }
            self.ptr = std::ptr::null_mut();
        }
        if !self.cb_ctx.is_null() {
            // SAFETY: Callback was detached above; reclaim the `Arc::into_raw` reference.
            unsafe {
                drop(Arc::from_raw(self.cb_ctx));
            }
            self.cb_ctx = std::ptr::null();
        }
    }
}

/// RAII cleanup for an unowned `mpv_handle` during `Mpv::new` initialization.
struct InitHandle(*mut mpv_handle);

impl InitHandle {
    fn into_raw(mut self) -> *mut mpv_handle {
        let h = self.0;
        self.0 = std::ptr::null_mut();
        h
    }
}

impl Drop for InitHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            if let Ok((_, f)) = lib() {
                // SAFETY: Initialization failed before ownership moved to `Mpv`.
                unsafe { (f.terminate_destroy)(self.0) };
            }
            self.0 = std::ptr::null_mut();
        }
    }
}

/// A rendered video frame (BGRA, alpha forced to 255).
#[allow(dead_code)]
pub struct VideoFrame {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
    pub picture_serial: u64,
    /// Throttled (~3 Hz) letterbox/pillarbox scan computed off the UI thread when `aspect_mode == "auto"`.
    pub detected_bars: Option<Option<(f32, f32)>>,
}

struct RenderShared {
    wake: Mutex<bool>,
    cv: Condvar,
    target: Mutex<(u32, u32)>,
    frame: Mutex<Option<VideoFrame>>,
    presented_frames: AtomicU64,
    stop: AtomicBool,
    force: AtomicBool,
}

pub struct Mpv {
    h: Arc<Handle>,
    backend: super::surface::RenderBackend,
    render: Arc<RenderShared>,
    stop_events: Arc<AtomicBool>,
    threads: Mutex<Vec<std::thread::JoinHandle<()>>>,
}

unsafe extern "C" fn on_render_update(ctx: *mut c_void) {
    if ctx.is_null() {
        return;
    }
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: `ctx` holds a strong `Arc::into_raw` reference reclaimed only after `rc_free`.
        let shared = unsafe { &*(ctx as *const RenderShared) };
        let mut w = shared.wake.lock();
        *w = true;
        shared.cv.notify_one();
    }));
}

#[repr(C, align(64))]
#[derive(Clone, Copy)]
struct Block([u8; 64]);

impl Mpv {
    /// Initializes `libmpv` using the software render API (`"sw"`) composited inside GPUI.
    pub fn new(
        options: &[(&str, &str)],
        events: impl Fn(MpvEvent) + Send + Sync + 'static,
    ) -> Result<Arc<Self>> {
        Self::new_inner(options, None, events)
    }

    /// Initializes `libmpv` attached directly to a native child window handle (`wid`) with
    /// zero-copy GPU presentation (`vo=gpu`).
    pub fn new_native(
        options: &[(&str, &str)],
        wid: i64,
        events: impl Fn(MpvEvent) + Send + Sync + 'static,
    ) -> Result<Arc<Self>> {
        if wid == 0 {
            return Err(anyhow!("native video surface wid is zero"));
        }
        Self::new_inner(options, Some(wid), events)
    }

    /// Returns the active rendering backend for this `libmpv` instance.
    pub fn backend(&self) -> super::surface::RenderBackend {
        self.backend
    }

    fn new_inner(
        options: &[(&str, &str)],
        wid: Option<i64>,
        events: impl Fn(MpvEvent) + Send + Sync + 'static,
    ) -> Result<Arc<Self>> {
        let (_, f) = lib()?;
        let events = Arc::new(events);
        let backend = if wid.is_some() {
            super::surface::RenderBackend::NativeGpu
        } else {
            super::surface::RenderBackend::Software
        };
        // SAFETY: All FFI pointers are valid CStrings or stack-pinned structs for the call duration.
        unsafe {
            let h_raw = (f.create)();
            if h_raw.is_null() {
                return Err(anyhow!("mpv_create failed"));
            }
            let init_h = InitHandle(h_raw);
            let h = init_h.0;
            for (k, v) in options {
                let kc = CString::new(*k)?;
                let vc = CString::new(*v)?;
                let rc = (f.set_option_string)(h, kc.as_ptr(), vc.as_ptr());
                if wid.is_some() && is_required_native_option(k) && rc < 0 {
                    return Err(anyhow!("mpv option {k}={v} failed: {}", err_str(rc)));
                }
            }
            if let Some(w) = wid {
                let k = CString::new("wid")?;
                let v = CString::new(w.to_string())?;
                let rc = (f.set_option_string)(h, k.as_ptr(), v.as_ptr());
                if rc < 0 {
                    return Err(anyhow!("mpv wid option failed: {}", err_str(rc)));
                }
            }
            let rc = (f.initialize)(h);
            if rc < 0 {
                return Err(anyhow!("mpv_initialize failed: {}", err_str(rc)));
            }
            for (i, (name, fmt)) in OBSERVED.iter().enumerate() {
                let n = CString::new(*name)?;
                (f.observe_property)(h, i as u64, n.as_ptr(), *fmt);
            }
            let render = Arc::new(RenderShared {
                wake: Mutex::new(false),
                cv: Condvar::new(),
                target: Mutex::new((640, 360)),
                frame: Mutex::new(None),
                presented_frames: AtomicU64::new(0),
                stop: AtomicBool::new(false),
                force: AtomicBool::new(false),
            });
            let rc_ptr = if wid.is_none() {
                let api = CString::new("sw")?;
                let mut params = [
                    mpv_render_param {
                        kind: RP_API_TYPE,
                        data: api.as_ptr() as *mut c_void,
                    },
                    mpv_render_param {
                        kind: 0,
                        data: std::ptr::null_mut(),
                    },
                ];
                let mut rctx: *mut mpv_render_context = std::ptr::null_mut();
                let rc = (f.rc_create)(&mut rctx, h, params.as_mut_ptr());
                if rc < 0 || rctx.is_null() {
                    return Err(anyhow!("render context: {}", err_str(rc)));
                }
                let cb_ctx = Arc::into_raw(render.clone());
                let rc_ptr = RenderCtx { ptr: rctx, cb_ctx };
                (f.rc_set_update_callback)(
                    rc_ptr.ptr,
                    Some(on_render_update),
                    cb_ctx as *mut c_void,
                );
                Some(rc_ptr)
            } else {
                None
            };

            let handle = Arc::new(Handle(init_h.into_raw()));
            let stop_events = Arc::new(AtomicBool::new(false));
            let mpv = Arc::new(Mpv {
                h: handle.clone(),
                backend,
                render: render.clone(),
                stop_events: stop_events.clone(),
                threads: Mutex::new(Vec::new()),
            });

            let ev_handle = handle.clone();
            let ev_stop = stop_events.clone();
            let ev_cb = events.clone();
            let t1 = std::thread::Builder::new()
                .name("mpv-events".into())
                .spawn(move || {
                    let Ok((_, f)) = lib() else { return };
                    loop {
                        if ev_stop.load(Ordering::Acquire) {
                            break;
                        }
                        let e = (f.wait_event)(ev_handle.0, -1.0);
                        if e.is_null() {
                            continue;
                        }
                        let e = &*e;
                        match e.event_id {
                            0 => {
                                if ev_stop.load(Ordering::Acquire) {
                                    break;
                                }
                            }
                            EV_SHUTDOWN => {
                                ev_cb(MpvEvent::Shutdown);
                                break;
                            }
                            EV_FILE_LOADED => ev_cb(MpvEvent::FileLoaded),
                            EV_PLAYBACK_RESTART => ev_cb(MpvEvent::PlaybackRestart),
                            EV_END_FILE => {
                                if e.data.is_null() {
                                    continue;
                                }
                                let d = &*(e.data as *const mpv_event_end_file);
                                ev_cb(MpvEvent::EndFile {
                                    eof: d.reason == 0,
                                    stopped: d.reason == 2,
                                    error: (d.reason == 4).then(|| err_str(d.error)),
                                });
                            }
                            EV_PROPERTY_CHANGE => {
                                if e.data.is_null() {
                                    continue;
                                }
                                let p = &*(e.data as *const mpv_event_property);
                                let idx = e.reply_userdata as usize;
                                if idx < OBSERVED.len() {
                                    let name = OBSERVED[idx].0;
                                    let val = if p.data.is_null() {
                                        (name == "sub-text").then(|| PropValue::Str(String::new()))
                                    } else {
                                        match p.format {
                                            MPV_FORMAT_DOUBLE => {
                                                Some(PropValue::Double(*(p.data as *const f64)))
                                            }
                                            MPV_FORMAT_FLAG => {
                                                Some(PropValue::Flag(*(p.data as *const c_int) != 0))
                                            }
                                            MPV_FORMAT_NODE => {
                                                (&*p.data.cast::<Node>()).cache_state()
                                            }
                                            MPV_FORMAT_STRING => {
                                                let s = *(p.data as *const *const c_char);
                                                (!s.is_null()).then(|| {
                                                    PropValue::Str(
                                                        CStr::from_ptr(s)
                                                            .to_string_lossy()
                                                            .into_owned(),
                                                    )
                                                })
                                            }
                                            _ => None,
                                        }
                                    };
                                    #[cfg(windows)]
                                    if name == "core-idle" {
                                        set_playback_awake(matches!(
                                            val.as_ref(),
                                            Some(PropValue::Flag(false))
                                        ));
                                    }
                                    if let Some(v) = val {
                                        ev_cb(MpvEvent::Prop(name, v));
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                    #[cfg(windows)]
                    set_playback_awake(false);
                });
            let t1 = match t1 {
                Ok(t) => t,
                Err(e) => {
                    if let Some(rc) = rc_ptr {
                        rc.free_now(f);
                    }
                    return Err(e.into());
                }
            };
            mpv.threads.lock().push(t1);

            if let Some(rc_ptr) = rc_ptr {
                let r = render.clone();
                let frame_cb = events.clone();
                let t2 = std::thread::Builder::new()
                    .name("mpv-render".into())
                    .spawn(move || {
                        let rc_ptr = rc_ptr;
                        let Ok((_, f)) = lib() else { return };
                        // Allocated lazily only if the allocator returns a pointer not aligned to 4 bytes.
                        let mut aligned_scratch: Vec<Block> = Vec::new();
                        let mut spare_buf: Vec<u8> = Vec::new();
                        let mut last_size = (0u32, 0u32);
                        let mut last_bar_scan = std::time::Instant::now()
                            .checked_sub(std::time::Duration::from_secs(1))
                            .unwrap_or_else(std::time::Instant::now);
                        let fmt = CString::new("bgr0").expect("static cstring");
                        loop {
                            {
                                let mut w = r.wake.lock();
                                while !*w && !r.stop.load(Ordering::Relaxed) {
                                    r.cv.wait(&mut w);
                                }
                                *w = false;
                            }
                            if r.stop.load(Ordering::Relaxed) {
                                break;
                            }
                            let flags = (f.rc_update)(rc_ptr.ptr);
                            let forced = r.force.swap(false, Ordering::Relaxed);
                            if flags & RENDER_UPDATE_FRAME == 0 && !forced {
                                continue;
                            }
                            let (tw, th) = *r.target.lock();
                            let w = tw.max(16).div_ceil(16) * 16;
                            let h = th.max(16);
                            let stride = w as usize * 4;
                            let bytes = stride * h as usize;
                            let mut info = RenderFrameInfo::default();
                            let info_param = mpv_render_param {
                                kind: RP_NEXT_FRAME_INFO,
                                data: (&mut info as *mut RenderFrameInfo).cast(),
                            };
                            let info_result = (f.rc_get_info)(rc_ptr.ptr, info_param);
                            let info_flags = (info_result >= 0).then_some(info.flags);
                            let new_picture = match info_flags {
                                Some(f) => {
                                    f & (FRAME_PRESENT | FRAME_REDRAW | FRAME_REPEAT)
                                        == FRAME_PRESENT
                                }
                                None => flags & RENDER_UPDATE_FRAME != 0,
                            };
                            let presented = r.presented_frames.load(Ordering::Relaxed);
                            if should_skip_sw_frame(
                                info_flags,
                                forced,
                                (w, h) == last_size,
                                presented,
                            ) {
                                let mut skip: c_int = 1;
                                let mut no_block: c_int = 0;
                                let mut skip_params = [
                                    mpv_render_param {
                                        kind: RP_SKIP_RENDERING,
                                        data: &mut skip as *mut c_int as *mut c_void,
                                    },
                                    mpv_render_param {
                                        kind: RP_BLOCK_FOR_TARGET_TIME,
                                        data: &mut no_block as *mut c_int as *mut c_void,
                                    },
                                    mpv_render_param {
                                        kind: 0,
                                        data: std::ptr::null_mut(),
                                    },
                                ];
                                let _ = (f.rc_render)(rc_ptr.ptr, skip_params.as_mut_ptr());
                                continue;
                            }

                            let mut data = r
                                .frame
                                .lock()
                                .take()
                                .map(|f| f.data)
                                .filter(|d| d.capacity() >= bytes)
                                .or_else(|| {
                                    (spare_buf.capacity() >= bytes)
                                        .then(|| std::mem::take(&mut spare_buf))
                                })
                                .unwrap_or_default();
                            if data.len() != bytes {
                                data.resize(bytes, 0);
                            }

                            let direct_aligned = data.as_ptr().cast::<u32>().is_aligned();
                            let out_ptr = if direct_aligned {
                                data.as_mut_ptr() as *mut c_void
                            } else {
                                let blocks = bytes.div_ceil(64);
                                if aligned_scratch.len() != blocks {
                                    aligned_scratch.resize(blocks, Block([0; 64]));
                                }
                                aligned_scratch.as_mut_ptr() as *mut c_void
                            };

                            let mut size = [w as c_int, h as c_int];
                            let mut stride_v: usize = stride;
                            let mut no_block: c_int = 0;
                            let mut params = [
                                mpv_render_param {
                                    kind: RP_SW_SIZE,
                                    data: size.as_mut_ptr() as *mut c_void,
                                },
                                mpv_render_param {
                                    kind: RP_SW_FORMAT,
                                    data: fmt.as_ptr() as *mut c_void,
                                },
                                mpv_render_param {
                                    kind: RP_SW_STRIDE,
                                    data: &mut stride_v as *mut usize as *mut c_void,
                                },
                                mpv_render_param {
                                    kind: RP_SW_POINTER,
                                    data: out_ptr,
                                },
                                mpv_render_param {
                                    kind: RP_BLOCK_FOR_TARGET_TIME,
                                    data: &mut no_block as *mut c_int as *mut c_void,
                                },
                                mpv_render_param {
                                    kind: 0,
                                    data: std::ptr::null_mut(),
                                },
                            ];
                            let t0 = std::time::Instant::now();
                            let rc = (f.rc_render)(rc_ptr.ptr, params.as_mut_ptr());
                            crate::perf::add(
                                &crate::perf::MPV_RENDER_US,
                                t0.elapsed().as_micros() as u64,
                            );
                            crate::perf::add(&crate::perf::MPV_FRAMES, 1);
                            if rc < 0 {
                                spare_buf = data;
                                continue;
                            }
                            if !direct_aligned {
                                let src =
                                    std::slice::from_raw_parts(aligned_scratch.as_ptr() as *const u8, bytes);
                                data.copy_from_slice(src);
                            }
                            mask_alpha_opaque_in_place(&mut data);
                            last_size = (w, h);
                            let picture_serial = if new_picture {
                                r.presented_frames.fetch_add(1, Ordering::Relaxed) + 1
                            } else {
                                presented
                            };
                            let detected_bars =
                                if last_bar_scan.elapsed() >= std::time::Duration::from_millis(333)
                                {
                                    last_bar_scan = std::time::Instant::now();
                                    if crate::store::settings_snapshot().aspect_mode == "auto" {
                                        Some(crate::player::aspect::detect_bars(&data, w, h))
                                    } else {
                                        None
                                    }
                                } else {
                                    None
                                };
                            *r.frame.lock() = Some(VideoFrame {
                                width: w,
                                height: h,
                                data,
                                picture_serial,
                                detected_bars,
                            });
                            frame_cb(MpvEvent::Frame);
                        }
                        rc_ptr.free_now(f);
                    })?;
                mpv.threads.lock().push(t2);
            }
            Ok(mpv)
        }
    }

    pub fn set_render_size(&self, w: u32, h: u32) {
        if self.backend == super::surface::RenderBackend::NativeGpu {
            return;
        }
        let mut t = self.render.target.lock();
        let (w, h) = (w.clamp(16, 3840), h.clamp(16, 2160));
        if *t != (w, h) {
            *t = (w, h);
            drop(t);
            self.redraw();
        }
    }

    pub fn redraw(&self) {
        if self.backend == super::surface::RenderBackend::NativeGpu {
            return;
        }
        self.render.force.store(true, Ordering::Relaxed);
        let mut w = self.render.wake.lock();
        *w = true;
        self.render.cv.notify_one();
    }

    /// Resets the presented frame counter on channel switch or stop so the next
    /// stream's initial frame is never skipped by repeat suppression.
    pub fn reset_presented_frames(&self) {
        self.render.presented_frames.store(0, Ordering::Relaxed);
    }

    pub fn take_frame(&self) -> Option<VideoFrame> {
        self.render.frame.lock().take()
    }

    pub fn command(&self, args: &[&str]) -> Result<()> {
        let (_, f) = lib()?;
        let cs: Vec<CString> = args
            .iter()
            .map(|a| CString::new(*a).map_err(|_| anyhow!("mpv command argument contains NUL")))
            .collect::<Result<_>>()?;
        let mut ptrs: Vec<*const c_char> = cs.iter().map(|c| c.as_ptr()).collect();
        ptrs.push(std::ptr::null());
        // SAFETY: `ptrs` is null-terminated and `cs` lives across the call.
        let rc = unsafe { (f.command_async)(self.h.0, 0, ptrs.as_mut_ptr()) };
        if rc < 0 {
            Err(anyhow!("mpv command {:?}: {}", args.first(), err_str(rc)))
        } else {
            Ok(())
        }
    }

    pub fn command_sync(&self, args: &[&str]) -> Result<()> {
        let (_, f) = lib()?;
        let cs: Vec<CString> = args
            .iter()
            .map(|a| CString::new(*a).map_err(|_| anyhow!("mpv command argument contains NUL")))
            .collect::<Result<_>>()?;
        let mut ptrs: Vec<*const c_char> = cs.iter().map(|c| c.as_ptr()).collect();
        ptrs.push(std::ptr::null());
        // SAFETY: `ptrs` is null-terminated and `cs` lives across the call.
        let rc = unsafe { (f.command)(self.h.0, ptrs.as_mut_ptr()) };
        if rc < 0 {
            Err(anyhow!("mpv command {:?}: {}", args.first(), err_str(rc)))
        } else {
            Ok(())
        }
    }

    pub fn set(&self, name: &str, value: &str) {
        if let Ok((_, f)) = lib()
            && let Ok(n) = CString::new(name)
            && let Ok(v) = CString::new(value)
        {
            let mut p: *const c_char = v.as_ptr();
            // SAFETY: Pointers remain valid for the duration of `mpv_set_property_async`.
            unsafe {
                (f.set_property_async)(
                    self.h.0,
                    0,
                    n.as_ptr(),
                    MPV_FORMAT_STRING,
                    &mut p as *mut *const c_char as *mut c_void,
                );
            }
        }
    }

    /// Sets a string-list property (such as `http-header-fields`) via `MPV_FORMAT_NODE_ARRAY`
    /// so values containing commas or special characters cannot split into extra list entries.
    pub fn set_string_list(&self, name: &str, values: &[String]) {
        let Ok((_, f)) = lib() else { return };
        let Ok(n) = CString::new(name) else { return };
        let Ok(c_vals): Result<Vec<CString>, _> =
            values.iter().map(|v| CString::new(v.as_str())).collect()
        else {
            return;
        };
        let nodes: Vec<Node> = c_vals
            .iter()
            .map(|cs| Node {
                value: NodeValue {
                    string: cs.as_ptr(),
                },
                format: MPV_FORMAT_STRING,
            })
            .collect();
        let list = NodeList {
            num: nodes.len() as c_int,
            values: if nodes.is_empty() {
                std::ptr::null()
            } else {
                nodes.as_ptr()
            },
            keys: std::ptr::null(),
        };
        let mut root = Node {
            value: NodeValue { list: &list },
            format: MPV_FORMAT_NODE_ARRAY,
        };
        // SAFETY: `c_vals`, `nodes`, `list`, and `root` stay alive for the synchronous copy made by `mpv_set_property_async`.
        unsafe {
            (f.set_property_async)(
                self.h.0,
                0,
                n.as_ptr(),
                MPV_FORMAT_NODE,
                (&mut root as *mut Node).cast(),
            );
        }
    }

    pub fn set_f64(&self, name: &str, mut value: f64) {
        if !value.is_finite() {
            return;
        }
        if let Ok((_, f)) = lib()
            && let Ok(n) = CString::new(name)
        {
            // SAFETY: `value` is a valid stack double.
            unsafe {
                (f.set_property_async)(
                    self.h.0,
                    0,
                    n.as_ptr(),
                    MPV_FORMAT_DOUBLE,
                    &mut value as *mut f64 as *mut c_void,
                );
            }
        }
    }

    pub fn set_flag(&self, name: &str, value: bool) {
        if let Ok((_, f)) = lib()
            && let Ok(n) = CString::new(name)
        {
            let mut v: c_int = value as c_int;
            // SAFETY: `v` is a valid stack c_int flag.
            unsafe {
                (f.set_property_async)(
                    self.h.0,
                    0,
                    n.as_ptr(),
                    MPV_FORMAT_FLAG,
                    &mut v as *mut c_int as *mut c_void,
                );
            }
        }
    }

    #[allow(dead_code)]
    pub fn get_f64(&self, name: &str) -> Option<f64> {
        let (_, f) = lib().ok()?;
        let n = CString::new(name).ok()?;
        let mut v: f64 = 0.0;
        // SAFETY: `v` is a valid stack double.
        let rc = unsafe {
            (f.get_property)(
                self.h.0,
                n.as_ptr(),
                MPV_FORMAT_DOUBLE,
                &mut v as *mut f64 as *mut c_void,
            )
        };
        (rc >= 0).then_some(v)
    }

    #[allow(dead_code)]
    pub fn get_string(&self, name: &str) -> Option<String> {
        let (_, f) = lib().ok()?;
        let n = CString::new(name).ok()?;
        let mut p: *mut c_char = std::ptr::null_mut();
        // SAFETY: `mpv_get_property` allocates a string freed via `mpv_free`.
        let rc = unsafe {
            (f.get_property)(
                self.h.0,
                n.as_ptr(),
                MPV_FORMAT_STRING,
                &mut p as *mut *mut c_char as *mut c_void,
            )
        };
        if rc < 0 || p.is_null() {
            return None;
        }
        let s = unsafe { CStr::from_ptr(p).to_string_lossy().into_owned() };
        unsafe { (f.free)(p as *mut c_void) };
        Some(s)
    }
}

impl Drop for Mpv {
    fn drop(&mut self) {
        self.render.stop.store(true, Ordering::Relaxed);
        {
            let mut w = self.render.wake.lock();
            *w = true;
            self.render.cv.notify_all();
        }
        let threads: Vec<_> = self.threads.lock().drain(..).collect();
        let mut it = threads.into_iter();
        let ev = it.next();
        for t in it {
            let _ = t.join();
        }
        self.stop_events.store(true, Ordering::Release);
        let _ = self.command_sync(&["quit"]);
        if let Ok((_, f)) = lib() {
            // SAFETY: Wake `mpv_wait_event` in case `quit` failed or was ignored so `t1` cannot deadlock.
            unsafe {
                (f.wakeup)(self.h.0);
            }
        }
        if let Some(t) = ev {
            let _ = t.join();
        }
        if let Ok((_, f)) = lib() {
            // SAFETY: All threads using the handle (and render context) have exited.
            unsafe {
                (f.terminate_destroy)(self.h.0);
            }
        }
    }
}

fn err_str(rc: c_int) -> String {
    lib()
        .ok()
        .and_then(|(_, f)| {
            // SAFETY: `mpv_error_string` returns a static C string or null.
            let p = unsafe { (f.error_string)(rc) };
            (!p.is_null()).then(|| unsafe { CStr::from_ptr(p).to_string_lossy().into_owned() })
        })
        .unwrap_or_else(|| rc.to_string())
}

/// Forces the alpha byte of every 4-byte BGRA pixel in `buf` to `0xFF` in-place
/// using 64-bit word operations (two pixels per iteration).
pub(crate) fn mask_alpha_opaque_in_place(buf: &mut [u8]) {
    const ALPHA_U64: u64 = u64::from_ne_bytes([0, 0, 0, 0xFF, 0, 0, 0, 0xFF]);
    let (chunks, rem) = buf.as_chunks_mut::<8>();
    for chunk in chunks {
        let v = u64::from_ne_bytes(*chunk) | ALPHA_U64;
        *chunk = v.to_ne_bytes();
    }
    if let Some(px) = rem.get_mut(..4) {
        px[3] = 0xFF;
    }
}

/// Returns `true` for native GPU options whose `mpv_set_option_string` errors must
/// trigger automatic fallback to `"sw"`.
pub(crate) fn is_required_native_option(key: &str) -> bool {
    matches!(key, "vo" | "gpu-context" | "hwdec" | "wid")
}

/// Returns `true` when `sw` rendering can skip rasterizing and pushing a duplicate frame.
///
/// Only skips when `mpv_render_context_get_info` succeeded, `FRAME_REDRAW` is clear,
/// and the frame is either a repeat (`FRAME_REPEAT`) or empty (`flags == 0`). Never skips
/// the first frame after init/reset, forced redraws, or size changes.
pub(crate) fn should_skip_sw_frame(
    info_flags: Option<u64>,
    forced: bool,
    same_size: bool,
    presented_frames: u64,
) -> bool {
    let Some(flags) = info_flags else {
        return false;
    };
    if forced || !same_size || presented_frames == 0 || flags & FRAME_REDRAW != 0 {
        return false;
    }
    flags & FRAME_REPEAT != 0 || flags == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mask_alpha_opaque_handles_even_and_odd_pixel_counts() {
        let mut pixels = vec![10, 20, 30, 0, 40, 50, 60, 12, 70, 80, 90, 0];
        mask_alpha_opaque_in_place(&mut pixels);
        assert_eq!(
            pixels,
            vec![10, 20, 30, 0xFF, 40, 50, 60, 0xFF, 70, 80, 90, 0xFF]
        );
    }

    #[test]
    fn skip_sw_frame_never_suppresses_redraw_and_skips_unchanged_repeat() {
        // New picture must render.
        assert!(!should_skip_sw_frame(Some(FRAME_PRESENT), false, true, 5));
        // Redraw must NEVER be skipped, even combined with PRESENT or REPEAT.
        assert!(!should_skip_sw_frame(Some(FRAME_REDRAW), false, true, 5));
        assert!(!should_skip_sw_frame(
            Some(FRAME_PRESENT | FRAME_REDRAW),
            false,
            true,
            5
        ));
        assert!(!should_skip_sw_frame(
            Some(FRAME_REPEAT | FRAME_REDRAW),
            false,
            true,
            5
        ));
        // Repeat or empty flags after first frame at same size may skip.
        assert!(should_skip_sw_frame(Some(FRAME_REPEAT), false, true, 5));
        assert!(should_skip_sw_frame(
            Some(FRAME_PRESENT | FRAME_REPEAT),
            false,
            true,
            5
        ));
        assert!(should_skip_sw_frame(Some(0), false, true, 5));
        // Forced, size change, first frame, or missing frame info must render.
        assert!(!should_skip_sw_frame(Some(FRAME_REPEAT), true, true, 5));
        assert!(!should_skip_sw_frame(Some(FRAME_REPEAT), false, false, 5));
        assert!(!should_skip_sw_frame(Some(FRAME_REPEAT), false, true, 0));
        assert!(!should_skip_sw_frame(None, false, true, 5));
    }

    #[test]
    fn required_native_options_cover_gpu_surface_contract() {
        for key in ["vo", "gpu-context", "hwdec", "wid"] {
            assert!(is_required_native_option(key), "{key}");
        }
        assert!(!is_required_native_option("osc"));
    }
}

