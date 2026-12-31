//! Bounded LRU image cache for channel logos (`tvg-logo`) and UI imagery.
//! Uses a bounded LIFO work stack, public-host SSRF guard, and strict pre-decode image limits.
use futures::channel::oneshot;
use gpui_kit::*;
use parking_lot::{Condvar, Mutex};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::io::Cursor;
use std::rc::Rc;
use std::sync::{Arc, OnceLock};

const MAX_PIXELS: u64 = 96 * 96;
const MAX_SOURCE_DIM: u32 = 4096;
const MAX_DOWNLOAD_BYTES: u64 = 1024 * 1024;
const MAX_DECODE_ALLOC: u64 = 8 * 1024 * 1024;
const BUDGET_BYTES: usize = 4 * 1024 * 1024;
const MAX_FAILED_ENTRIES: usize = 512;
const MAX_QUEUE_LEN: usize = 32;
const IMAGE_WORKERS: usize = 2;
const OFF_SCREEN_AFTER: std::time::Duration = std::time::Duration::from_secs(2);

type LoadResult = Result<Arc<RenderImage>, ImageCacheError>;

enum Own {
    Loading(HashSet<EntityId>),
    Done(LoadResult),
}

enum Slot {
    Gpui(ImageCacheItem),
    Web {
        state: Rc<RefCell<Own>>,
        _task: Task<()>,
    },
}

impl Slot {
    fn get(&self) -> Option<LoadResult> {
        match self {
            Slot::Gpui(i) => i.get(),
            Slot::Web { state, .. } => match &*state.borrow() {
                Own::Done(r) => Some(r.clone()),
                Own::Loading(_) => None,
            },
        }
    }

    fn use_image(&self, window: &Window) -> Option<LoadResult> {
        match self {
            Slot::Gpui(i) => i.use_image(window),
            Slot::Web { state, .. } => match &mut *state.borrow_mut() {
                Own::Done(r) => Some(r.clone()),
                Own::Loading(views) => {
                    views.insert(window.current_view());
                    None
                }
            },
        }
    }

    fn new(resource: &Resource, cache_key: u64, cx: &mut App) -> Self {
        let url = match resource {
            Resource::Uri(u)
                if u.get(..7).is_some_and(|p| p.eq_ignore_ascii_case("http://"))
                    || u.get(..8).is_some_and(|p| p.eq_ignore_ascii_case("https://")) =>
            {
                u.to_string()
            }
            _ => return Slot::Gpui(ImageCacheItem::new(resource, cx)),
        };
        let state = Rc::new(RefCell::new(Own::Loading(HashSet::default())));
        let weak = Rc::downgrade(&state);
        let task = cx.spawn(async move |cx| {
            let result = fetch_in_background(url)
                .await
                .map_err(|e| ImageCacheError::Other(Arc::new(e)));
            let Some(state) = weak.upgrade() else {
                return;
            };
            let loaded_bytes = result.as_ref().ok().map(size_of).unwrap_or(0);
            let is_failed = result.is_err();
            let prev = std::mem::replace(&mut *state.borrow_mut(), Own::Done(result));
            cx.update(|cx| {
                // Account for memory immediately when background decode finishes, even if off-screen.
                if let Some(images) = cx.try_global::<Images>().map(|i| i.0.clone()) {
                    images.update(cx, |cache, cx| {
                        cache.record_finished(cache_key, loaded_bytes, is_failed, cx);
                    });
                }
                if let Own::Loading(views) = prev {
                    for v in views {
                        cx.notify(v);
                    }
                }
            });
        });
        Slot::Web { state, _task: task }
    }
}

type ImageRequest = (String, oneshot::Sender<anyhow::Result<Arc<RenderImage>>>);

struct WorkStack {
    jobs: Mutex<Vec<ImageRequest>>,
    cv: Condvar,
}

async fn fetch_in_background(url: String) -> anyhow::Result<Arc<RenderImage>> {
    static STACK: OnceLock<Arc<WorkStack>> = OnceLock::new();
    let stack = STACK.get_or_init(|| {
        let s = Arc::new(WorkStack {
            jobs: Mutex::new(Vec::new()),
            cv: Condvar::new(),
        });
        for i in 0..IMAGE_WORKERS {
            let s = s.clone();
            let _ = std::thread::Builder::new()
                .name(format!("streamtv-img-{i}"))
                .spawn(move || loop {
                    let job = {
                        let mut jobs = s.jobs.lock();
                        while jobs.is_empty() {
                            s.cv.wait(&mut jobs);
                        }
                        // LIFO: serve most recently visible channel logos first.
                        jobs.pop()
                    };
                    let Some((url, result)) = job else { continue };
                    if result.is_canceled() {
                        continue;
                    }
                    let decoded = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        fetch_decode(&url)
                    }))
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("image decode worker panicked")));
                    let _ = result.send(decoded);
                });
        }
        s
    });

    let (send, receive) = oneshot::channel();
    {
        let mut jobs = stack.jobs.lock();
        jobs.retain(|(_, tx)| !tx.is_canceled());
        if jobs.len() >= MAX_QUEUE_LEN {
            // Drop oldest off-screen queued request to prevent queue starvation on fast scroll.
            jobs.remove(0);
        }
        jobs.push((url, send));
        stack.cv.notify_one();
    }
    receive.await?
}

fn fetch_decode(url: &str) -> anyhow::Result<Arc<RenderImage>> {
    let bytes = crate::http::get_image_bytes(url, MAX_DOWNLOAD_BYTES)?;
    let mut reader = image::ImageReader::new(Cursor::new(&bytes)).with_guessed_format()?;
    let fmt = reader
        .format()
        .ok_or_else(|| anyhow::anyhow!("unrecognized image format"))?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SOURCE_DIM);
    limits.max_image_height = Some(MAX_SOURCE_DIM);
    limits.max_alloc = Some(MAX_DECODE_ALLOC);
    reader.limits(limits.clone());

    let (w, h) = reader.into_dimensions()?;
    if w == 0 || h == 0 || w > MAX_SOURCE_DIM || h > MAX_SOURCE_DIM {
        anyhow::bail!("image dimensions out of bounds: {w}x{h}");
    }

    let mut reader = image::ImageReader::with_format(Cursor::new(&bytes), fmt);
    reader.limits(limits);

    let img = reader.decode()?;
    let mut rgba = if (w as u64) * (h as u64) > MAX_PIXELS {
        let k = (MAX_PIXELS as f64 / (w as f64 * h as f64)).sqrt() as f32;
        let (nw, nh) = (
            ((w as f32 * k).round() as u32).max(1),
            ((h as f32 * k).round() as u32).max(1),
        );
        image::imageops::resize(
            &img.into_rgba8(),
            nw,
            nh,
            image::imageops::FilterType::Triangle,
        )
    } else {
        img.into_rgba8()
    };
    for px in rgba.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
    Ok(Arc::new(RenderImage::new(smallvec::smallvec![
        image::Frame::new(rgba)
    ])))
}

struct Entry {
    item: Slot,
    used_tick: u64,
    used_at: std::time::Instant,
    bytes: usize,
    failed: bool,
}

pub struct LruImageCache {
    items: HashMap<u64, Entry>,
    tick: u64,
    total: usize,
    failed_count: usize,
    trim_pending: bool,
}

#[derive(Clone)]
pub struct Images(pub Entity<LruImageCache>);
impl Global for Images {}

pub fn init(cx: &mut App) -> Entity<LruImageCache> {
    let e = cx.new(|_| LruImageCache {
        items: HashMap::new(),
        tick: 0,
        total: 0,
        failed_count: 0,
        trim_pending: false,
    });
    cx.set_global(Images(e.clone()));
    e
}

fn key(r: &Resource) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    r.hash(&mut h);
    h.finish()
}

fn size_of(img: &Arc<RenderImage>) -> usize {
    let s = img.size(0);
    (s.width.0.max(0) as usize)
        * (s.height.0.max(0) as usize)
        * 4
        * img.frame_count().max(1)
}

impl ImageCache for LruImageCache {
    fn load(
        &mut self,
        resource: &Resource,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Result<Arc<RenderImage>, ImageCacheError>> {
        self.tick += 1;
        let (t, now) = (self.tick, std::time::Instant::now());
        let k = key(resource);
        let e = self.items.entry(k).or_insert_with(|| Entry {
            item: Slot::new(resource, k, cx),
            used_tick: t,
            used_at: now,
            bytes: 0,
            failed: false,
        });
        e.used_tick = t;
        e.used_at = now;
        let r = e.item.use_image(window);
        if e.bytes == 0
            && let Some(Ok(img)) = &r
        {
            e.bytes = size_of(img);
            self.total += e.bytes;
        }
        self.schedule_trim_if_needed(cx);
        r
    }
}

impl LruImageCache {
    fn record_finished(&mut self, cache_key: u64, loaded_bytes: usize, is_failed: bool, cx: &mut App) {
        if let Some(e) = self.items.get_mut(&cache_key) {
            if loaded_bytes > 0 && e.bytes == 0 {
                e.bytes = loaded_bytes;
                self.total += loaded_bytes;
            }
            if is_failed && !e.failed {
                e.failed = true;
                self.failed_count += 1;
            }
        }
        self.prune_failed();
        self.schedule_trim_if_needed(cx);
    }

    fn prune_failed(&mut self) {
        if self.failed_count <= MAX_FAILED_ENTRIES {
            return;
        }
        let mut failed_keys: Vec<(u64, u64)> = self
            .items
            .iter()
            .filter(|(_, e)| e.failed)
            .map(|(k, e)| (e.used_tick, *k))
            .collect();
        failed_keys.sort_unstable();
        let target = MAX_FAILED_ENTRIES * 3 / 4;
        for (_, k) in failed_keys {
            if self.failed_count <= target {
                break;
            }
            if let Some(e) = self.items.remove(&k) {
                self.total = self.total.saturating_sub(e.bytes);
                if e.failed {
                    self.failed_count = self.failed_count.saturating_sub(1);
                }
            }
        }
    }

    fn schedule_trim_if_needed(&mut self, cx: &mut App) {
        if self.total > BUDGET_BYTES
            && !self.trim_pending
            && let Some(images) = cx.try_global::<Images>().map(|i| i.0.clone())
        {
            self.trim_pending = true;
            cx.spawn(async move |cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(500))
                    .await;
                cx.update(|cx| {
                    let _ = images.update(cx, |c, cx| {
                        c.trim_pending = false;
                        c.trim_off_screen(cx)
                    });
                });
            })
            .detach();
        }
    }

    fn trim_off_screen(&mut self, cx: &mut App) -> bool {
        if self.total <= BUDGET_BYTES {
            return false;
        }
        let now = std::time::Instant::now();
        let mut old: Vec<(u64, u64)> = self
            .items
            .iter()
            .filter(|(_, e)| now.saturating_duration_since(e.used_at) >= OFF_SCREEN_AFTER)
            .map(|(k, e)| (e.used_tick, *k))
            .collect();
        // If everything was touched recently, still evict oldest entries to respect BUDGET_BYTES.
        if old.is_empty() {
            old = self
                .items
                .iter()
                .filter(|(_, e)| e.bytes > 0)
                .map(|(k, e)| (e.used_tick, *k))
                .collect();
        }
        old.sort_unstable();
        let mut freed = false;
        for (_, k) in old {
            if self.total <= BUDGET_BYTES * 3 / 4 {
                break;
            }
            if let Some(e) = self.items.remove(&k) {
                self.total = self.total.saturating_sub(e.bytes);
                if e.failed {
                    self.failed_count = self.failed_count.saturating_sub(1);
                }
                if let Some(Ok(img)) = e.item.get() {
                    cx.drop_image(img, None);
                }
                freed = true;
            }
        }
        freed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn image_cache_constants_fit_compact_memory_budget() {
        assert!(MAX_PIXELS <= 96 * 96);
        assert!(BUDGET_BYTES <= 4 * 1024 * 1024);
        assert!(MAX_DECODE_ALLOC <= 8 * 1024 * 1024);
        assert!(MAX_DOWNLOAD_BYTES <= 1024 * 1024);
        assert_eq!(IMAGE_WORKERS, 2);
    }
}

