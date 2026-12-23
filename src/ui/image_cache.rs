//! Bounded LRU image cache for channel logos (`tvg-logo`) and UI imagery.
use futures::channel::oneshot;
use gpui_kit::*;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::sync::{Arc, Mutex, OnceLock, mpsc};

const MAX_PIXELS: u64 = 512 * 512;
const BUDGET_BYTES: usize = 32 * 1024 * 1024;
const OFF_SCREEN_AFTER: std::time::Duration = std::time::Duration::from_secs(1);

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

    fn new(resource: &Resource, cx: &mut App) -> Self {
        let url = match resource {
            Resource::Uri(u) if u.starts_with("http") => u.to_string(),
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
            let prev = std::mem::replace(&mut *state.borrow_mut(), Own::Done(result));
            if let Own::Loading(views) = prev {
                cx.update(|cx| {
                    for v in views {
                        cx.notify(v);
                    }
                });
            }
        });
        Slot::Web { state, _task: task }
    }
}

type ImageRequest = (String, oneshot::Sender<anyhow::Result<Arc<RenderImage>>>);

async fn fetch_in_background(url: String) -> anyhow::Result<Arc<RenderImage>> {
    static QUEUE: OnceLock<mpsc::Sender<ImageRequest>> = OnceLock::new();
    let queue = QUEUE.get_or_init(|| {
        let (sender, receiver) = mpsc::channel::<ImageRequest>();
        let receiver = Arc::new(Mutex::new(receiver));
        for _ in 0..6 {
            let receiver = receiver.clone();
            std::thread::spawn(move || loop {
                let job = receiver.lock().ok().and_then(|r| r.recv().ok());
                let Some((url, result)) = job else { break };
                if !result.is_canceled() {
                    let _ = result.send(fetch_decode(&url));
                }
            });
        }
        sender
    });
    let (send, receive) = oneshot::channel();
    queue
        .send((url, send))
        .map_err(|_| anyhow::anyhow!("image workers unavailable"))?;
    receive.await?
}

fn fetch_decode(url: &str) -> anyhow::Result<Arc<RenderImage>> {
    let bytes = crate::http::get_bytes_limited(url, &[], 8 * 1024 * 1024)?;
    let img = image::load_from_memory(&bytes)?;
    let (w, h) = (img.width(), img.height());
    let mut rgba = if w as u64 * h as u64 > MAX_PIXELS {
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
}

pub struct LruImageCache {
    items: HashMap<u64, Entry>,
    tick: u64,
    total: usize,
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
        let e = self.items.entry(key(resource)).or_insert_with(|| Entry {
            item: Slot::new(resource, cx),
            used_tick: t,
            used_at: now,
            bytes: 0,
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
                    let freed = images.update(cx, |c, cx| {
                        c.trim_pending = false;
                        c.trim_off_screen(cx)
                    });
                    if freed {
                        cx.refresh_windows();
                    }
                });
            })
            .detach();
        }
        r
    }
}

impl LruImageCache {
    fn trim_off_screen(&mut self, cx: &mut App) -> bool {
        let Some(newest) = self.items.values().map(|e| e.used_at).max() else {
            return false;
        };
        if self.total <= BUDGET_BYTES {
            return false;
        }
        let mut old: Vec<(u64, u64)> = self
            .items
            .iter()
            .filter(|(_, e)| e.used_at + OFF_SCREEN_AFTER < newest)
            .map(|(k, e)| (e.used_tick, *k))
            .collect();
        old.sort_unstable();
        let mut freed = false;
        for (_, k) in old {
            if self.total <= BUDGET_BYTES * 3 / 4 {
                break;
            }
            if let Some(e) = self.items.remove(&k) {
                self.total = self.total.saturating_sub(e.bytes);
                if let Some(Ok(img)) = e.item.get() {
                    cx.drop_image(img, None);
                }
                freed = true;
            }
        }
        freed
    }
}

