//! PDF import and page rendering (#285). hayro parses and rasterizes on the server only, behind the
//! `pdf` feature, which the desktop app turns on and the CLI leaves off. The limits, unit conversion, scale
//! buckets and the byte-budget LRU are plain Rust and always compiled; [`PdfService`] (the caches,
//! the render semaphore and the hayro calls) exists only with the feature.

use std::{collections::HashMap, hash::Hash};

/// Largest accepted upload (the `project_assets.byte_size` cap).
pub const MAX_UPLOAD: usize = 50 * 1024 * 1024;
/// Documents with more pages are refused before any page is rendered.
pub const MAX_PAGES: usize = 2000;
/// One import is one `write_ops` batch (at most `MAX_OPS_PER_CALL` ops): the notebook, the
/// document and its pages must fit.
pub const MAX_IMPORT_PAGES: usize = cboard_core::scene::MAX_OPS_PER_CALL - 2;
/// Largest page side in PDF points (200 in).
pub const MAX_SIDE_PT: f64 = 14_400.0;
/// Largest rendered side in pixels.
pub const MAX_PX: f64 = 4096.0;
/// Byte budget of the rendered-page cache. Kept beside the app's cache (#457): PNGs are 9-15x
/// smaller than decoded pages, and a hit takes under 1 ms against 10-25 ms to draw a page again.
pub const PAGE_CACHE_BYTES: usize = 64 * 1024 * 1024;
/// Parsed documents kept in memory, and their byte budget (each holds its whole file).
pub const DOC_CACHE_ENTRIES: usize = 8;
pub const DOC_CACHE_BYTES: usize = 128 * 1024 * 1024;
/// One parse or render may take this long before the request answers 503.
pub const RENDER_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
/// Parses and renders running at once (hostile PDFs can be slow).
pub const MAX_CONCURRENT: usize = 2;
/// Render scales are multiples of this (in hundredths: 5 = 0.05), so caches hit across zooms.
pub const SCALE_STEP: u32 = 5;
/// Largest requested scale (pixels per world px).
pub const MAX_SCALE: f64 = 4.0;

/// PDF points to world px (1 world unit = 1 CSS px at 96 dpi; 72 pt per inch).
pub fn pt_to_px(pt: f64) -> f64 {
    pt * 96.0 / 72.0
}

/// The scale bucket (hundredths of pixels per world px) for a page of `w_px` x `h_px` world px:
/// `requested` (non-finite means 1) clamped to [0.05, 4], lowered so neither side exceeds
/// [`MAX_PX`], then floored to a multiple of [`SCALE_STEP`].
pub fn scale_bucket(requested: f64, w_px: f64, h_px: f64) -> u32 {
    let requested = if requested.is_finite() {
        requested
    } else {
        1.0
    };
    let side = w_px.max(h_px).max(1.0);
    let s = requested
        .clamp(f64::from(SCALE_STEP) / 100.0, MAX_SCALE)
        .min(MAX_PX / side);
    let steps = (s * 100.0 / f64::from(SCALE_STEP)).floor() as u32;
    steps.max(1) * SCALE_STEP
}

/// Output pixel size of a page of `w_pt` x `h_pt` points rendered at bucket `b`.
pub fn pixel_size(w_pt: f64, h_pt: f64, b: u32) -> (u32, u32) {
    let k = render_factor(b);
    // hayro truncates `pt * factor` (as f32) the same way.
    (((w_pt as f32) * k) as u32, ((h_pt as f32) * k) as u32)
}

/// hayro's scale (pixels per PDF point) for bucket `b`.
pub fn render_factor(b: u32) -> f32 {
    b as f32 / 100.0 * (96.0 / 72.0)
}

/// `true` for a page size the renderer accepts.
pub fn page_size_ok(w_pt: f64, h_pt: f64) -> bool {
    [w_pt, h_pt]
        .iter()
        .all(|v| v.is_finite() && *v > 0.0 && *v <= MAX_SIDE_PT)
}

/// A least-recently-used map with a cost budget (bytes) and an optional entry cap. An entry
/// costing more than the whole budget is not kept.
pub struct Lru<K, V> {
    budget: usize,
    max_len: usize,
    used: usize,
    tick: u64,
    map: HashMap<K, (V, usize, u64)>,
}

impl<K: Eq + Hash + Clone, V: Clone> Lru<K, V> {
    pub fn new(budget: usize) -> Self {
        Self {
            budget,
            max_len: usize::MAX,
            used: 0,
            tick: 0,
            map: HashMap::new(),
        }
    }

    pub fn with_max_len(mut self, n: usize) -> Self {
        self.max_len = n.max(1);
        self
    }

    pub fn get(&mut self, k: &K) -> Option<V> {
        self.tick += 1;
        let tick = self.tick;
        self.map.get_mut(k).map(|e| {
            e.2 = tick;
            e.0.clone()
        })
    }

    pub fn insert(&mut self, k: K, v: V, cost: usize) {
        if let Some((_, c, _)) = self.map.remove(&k) {
            self.used -= c;
        }
        if cost > self.budget {
            return;
        }
        while self.used + cost > self.budget || self.map.len() >= self.max_len {
            let Some(oldest) = self
                .map
                .iter()
                .min_by_key(|(_, e)| e.2)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            if let Some((_, c, _)) = self.map.remove(&oldest) {
                self.used -= c;
            }
        }
        self.tick += 1;
        self.used += cost;
        self.map.insert(k, (v, cost, self.tick));
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    pub fn used(&self) -> usize {
        self.used
    }

    /// Empties the map and hands over what it held, to be dropped where the caller likes.
    #[cfg(feature = "pdf")]
    fn take(&mut self) -> HashMap<K, (V, usize, u64)> {
        self.used = 0;
        std::mem::take(&mut self.map)
    }
}

/// Why a PDF could not be parsed or rendered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PdfError {
    /// Not a PDF, or hayro could not read it (or panicked): 422.
    Invalid(String),
    /// Too many pages or a page too large: 422, refused before rendering.
    TooLarge(String),
    /// No render slot or the render ran past its timeout: 503.
    Busy,
    /// Something in this file has run past its timeout and is still running: 503.
    Slow,
}

#[cfg(feature = "pdf")]
pub use service::*;

#[cfg(feature = "pdf")]
mod service {
    use super::*;
    use hayro::{
        hayro_syntax::Pdf,
        vello_cpu::{peniko::ImageAlphaType, Pixels, Pixmap},
    };
    use image::{
        codecs::png::{CompressionType, FilterType, PngEncoder},
        ExtendedColorType, ImageEncoder as _, ImageResult,
    };
    use std::{
        panic::{catch_unwind, AssertUnwindSafe},
        sync::{
            atomic::{AtomicU64, Ordering},
            Arc, Mutex, MutexGuard,
        },
        time::{Duration, Instant},
    };
    use tokio::sync::Semaphore;

    /// A parsed document and its page sizes in points (checked against the limits).
    pub struct Doc {
        pub pdf: Pdf,
        pub sizes: Vec<(f64, f64)>,
        /// File size: the document cache's cost.
        pub bytes: usize,
    }

    /// Test hooks run inside the guarded closure, before the real work.
    #[doc(hidden)]
    #[derive(Debug, Clone, Copy)]
    pub enum Hook {
        Panic,
        Sleep(Duration),
    }

    /// Rendered pages by (asset, page, scale bucket).
    type PageKey = (String, u32, u32);

    pub struct PdfService {
        permits: Arc<Semaphore>,
        pages: Arc<Mutex<Lru<PageKey, Arc<Vec<u8>>>>>,
        /// Files with work past its timeout that has not ended, and how much of it. Nothing more
        /// of such a file starts, so one file cannot take every permit.
        overdue: Arc<Mutex<HashMap<String, usize>>>,
        docs: Mutex<Lru<String, Arc<Doc>>>,
        /// When either cache was last read or filled. Locked after a cache lock, never before.
        used_at: Arc<Mutex<Instant>>,
        renders: AtomicU64,
        page_hits: AtomicU64,
        timeout: Mutex<Duration>,
        hook: Mutex<Option<Hook>>,
    }

    fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
        m.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn touch(used_at: &Mutex<Instant>) {
        *lock(used_at) = Instant::now();
    }

    impl Default for PdfService {
        fn default() -> Self {
            Self::new(PAGE_CACHE_BYTES)
        }
    }

    impl PdfService {
        pub fn new(page_cache_bytes: usize) -> Self {
            Self {
                permits: Arc::new(Semaphore::new(MAX_CONCURRENT)),
                pages: Arc::new(Mutex::new(Lru::new(page_cache_bytes))),
                overdue: Arc::default(),
                docs: Mutex::new(Lru::new(DOC_CACHE_BYTES).with_max_len(DOC_CACHE_ENTRIES)),
                used_at: Arc::new(Mutex::new(Instant::now())),
                renders: AtomicU64::new(0),
                page_hits: AtomicU64::new(0),
                timeout: Mutex::new(RENDER_TIMEOUT),
                hook: Mutex::new(None),
            }
        }

        /// Pages rasterized so far (cache misses).
        pub fn renders(&self) -> u64 {
            self.renders.load(Ordering::Relaxed)
        }

        /// Page requests answered from the cache.
        pub fn page_hits(&self) -> u64 {
            self.page_hits.load(Ordering::Relaxed)
        }

        /// Render slots free now.
        pub fn available_permits(&self) -> usize {
            self.permits.available_permits()
        }

        #[doc(hidden)]
        pub fn set_hook(&self, hook: Option<Hook>) {
            *lock(&self.hook) = hook;
        }

        #[doc(hidden)]
        pub fn set_timeout(&self, t: Duration) {
            *lock(&self.timeout) = t;
        }

        pub fn doc(&self, asset: &str) -> Option<Arc<Doc>> {
            let mut docs = lock(&self.docs);
            touch(&self.used_at);
            docs.get(&asset.to_owned())
        }

        pub fn keep_doc(&self, asset: &str, doc: Arc<Doc>) {
            let cost = doc.bytes;
            let mut docs = lock(&self.docs);
            touch(&self.used_at);
            docs.insert(asset.to_owned(), doc, cost);
        }

        /// Empties both caches once nothing was read from or put into them for `idle`, and returns
        /// the bytes freed.
        /// INV: a page or document in use stays usable, because its user holds an `Arc`.
        pub fn free_idle(&self, idle: Duration) -> usize {
            // Both caches stay locked, so no use can come between the check and the clearing.
            let mut pages = lock(&self.pages);
            let mut docs = lock(&self.docs);
            if lock(&self.used_at).elapsed() < idle {
                return 0;
            }
            let freed = pages.used() + docs.used();
            let held = (pages.take(), docs.take());
            drop((pages, docs));
            drop(held);
            freed
        }

        /// Bytes both caches hold.
        pub fn cached_bytes(&self) -> usize {
            lock(&self.pages).used() + lock(&self.docs).used()
        }

        /// Runs `f` on the blocking pool under a render permit, with a timeout and `catch_unwind`.
        /// The permit moves into the closure, so a thread stuck past the timeout stays counted.
        /// `asset` names the stored file being worked on.
        pub async fn run<T: Send + 'static>(
            &self,
            asset: Option<&str>,
            f: impl FnOnce() -> Result<T, PdfError> + Send + 'static,
        ) -> Result<T, PdfError> {
            if asset.is_some_and(|a| lock(&self.overdue).contains_key(a)) {
                return Err(PdfError::Slow);
            }
            let timeout = *lock(&self.timeout);
            let hook = *lock(&self.hook);
            let permit = tokio::time::timeout(timeout, Arc::clone(&self.permits).acquire_owned())
                .await
                .map_err(|_| PdfError::Busy)?
                .map_err(|_| PdfError::Busy)?;
            let mut task = tokio::task::spawn_blocking(move || {
                let _permit = permit;
                catch_unwind(AssertUnwindSafe(|| {
                    match hook {
                        Some(Hook::Panic) => panic!("injected PDF renderer panic"),
                        Some(Hook::Sleep(d)) => std::thread::sleep(d),
                        None => {}
                    }
                    f()
                }))
            });
            match tokio::time::timeout(timeout, &mut task).await {
                Err(_) => {
                    if let Some(asset) = asset.map(str::to_owned) {
                        *lock(&self.overdue).entry(asset.clone()).or_default() += 1;
                        let overdue = Arc::clone(&self.overdue);
                        tokio::spawn(async move {
                            let _ = task.await;
                            let mut overdue = lock(&overdue);
                            if let Some(n) = overdue.get_mut(&asset) {
                                *n -= 1;
                                if *n == 0 {
                                    overdue.remove(&asset);
                                }
                            }
                        });
                    }
                    Err(PdfError::Busy)
                }
                Ok(Err(_)) | Ok(Ok(Err(_))) => Err(PdfError::Invalid(
                    "the PDF renderer failed on this file".into(),
                )),
                Ok(Ok(Ok(r))) => r,
            }
        }

        /// A cached page, counting the hit.
        pub fn cached_page(&self, asset: &str, page: u32, bucket: u32) -> Option<Arc<Vec<u8>>> {
            let hit = {
                let mut pages = lock(&self.pages);
                touch(&self.used_at);
                pages.get(&(asset.to_owned(), page, bucket))
            };
            if hit.is_some() {
                self.page_hits.fetch_add(1, Ordering::Relaxed);
            }
            hit
        }

        /// Renders page `index` of `doc` at `bucket` (guarded) and caches the PNG, also when it is
        /// done too late for this request.
        pub async fn render(
            &self,
            asset: &str,
            doc: Arc<Doc>,
            index: u32,
            bucket: u32,
        ) -> Result<Arc<Vec<u8>>, PdfError> {
            let pages = Arc::clone(&self.pages);
            let used_at = Arc::clone(&self.used_at);
            let key = (asset.to_owned(), index, bucket);
            let png = self
                .run(Some(asset), move || {
                    let png = Arc::new(render_png(&doc, index, bucket)?);
                    let mut pages = lock(&pages);
                    touch(&used_at);
                    pages.insert(key, Arc::clone(&png), png.len());
                    drop(pages);
                    Ok(png)
                })
                .await?;
            self.renders.fetch_add(1, Ordering::Relaxed);
            Ok(png)
        }
    }

    /// Parses `bytes` and checks the page count and every page size before anything renders.
    pub fn parse(bytes: Arc<Vec<u8>>) -> Result<Doc, PdfError> {
        if !bytes.starts_with(b"%PDF-") {
            return Err(PdfError::Invalid("not a PDF (no %PDF- header)".into()));
        }
        let bytes_len = bytes.len();
        let pdf = Pdf::new(bytes).map_err(|e| PdfError::Invalid(format!("unreadable PDF: {e}")))?;
        let pages = pdf.pages();
        if pages.is_empty() {
            return Err(PdfError::Invalid("the PDF has no pages".into()));
        }
        if pages.len() > MAX_PAGES {
            return Err(PdfError::TooLarge(format!(
                "the PDF has {} pages (limit {MAX_PAGES})",
                pages.len()
            )));
        }
        let mut sizes = Vec::with_capacity(pages.len());
        for (i, p) in pages.iter().enumerate() {
            let (w, h) = p.render_dimensions();
            let (w, h) = (f64::from(w), f64::from(h));
            if !page_size_ok(w, h) {
                return Err(PdfError::TooLarge(format!(
                    "page {} is {w:.0}x{h:.0} pt (limit {MAX_SIDE_PT} pt per side)",
                    i + 1
                )));
            }
            sizes.push((w, h));
        }
        Ok(Doc {
            pdf,
            sizes,
            bytes: bytes_len,
        })
    }

    fn render_png(doc: &Doc, index: u32, bucket: u32) -> Result<Vec<u8>, PdfError> {
        let page = doc
            .pdf
            .pages()
            .get(index as usize)
            .ok_or_else(|| PdfError::Invalid("no such page".into()))?;
        let k = render_factor(bucket);
        let pixmap = hayro::render(
            page,
            &hayro::RenderCache::new(),
            &hayro::hayro_interpret::InterpreterSettings::default(),
            &hayro::RenderSettings::default(),
            &hayro::PixmapSettings {
                x_scale: k,
                y_scale: k,
                bg_color: hayro::vello_cpu::color::palette::css::WHITE,
            },
        );
        let mut png =
            encode(pixmap).map_err(|e| PdfError::Invalid(format!("PNG encoding failed: {e}")))?;
        // The encoder leaves up to as much room again, which the cache budget would not count.
        png.shrink_to_fit();
        Ok(png)
    }

    /// `Pixmap::into_png` at level 3 and not the default 6: a third faster, and 1% larger. Without
    /// the row filters, text pages are up to 20% smaller, but scanned ones up to twice as large.
    fn encode(pixmap: Pixmap) -> ImageResult<Vec<u8>> {
        let (width, height) = (pixmap.width().into(), pixmap.height().into());
        let (color, pixels) = match pixmap.try_take_rgb8(ImageAlphaType::Alpha) {
            Pixels::Rgb8(pixels) => (ExtendedColorType::Rgb8, pixels),
            Pixels::Rgba8(pixels) => (ExtendedColorType::Rgba8, pixels),
        };
        let mut png = Vec::new();
        PngEncoder::new_with_quality(&mut png, CompressionType::Level(3), FilterType::Adaptive)
            .write_image(&pixels, width, height, color)?;
        Ok(png)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// The pixels are those of the library's own encoder.
        #[test]
        fn an_encoded_page_has_every_pixel_of_the_drawn_one() {
            let mut seed = 1u32;
            for (width, height) in [(1, 1), (1, 300), (300, 1), (7, 5), (333, 257)] {
                for alpha in [255, 128, 0] {
                    for noise in [false, true] {
                        let mut pixmap = Pixmap::new(width, height);
                        let (pixels, _) = pixmap.data_as_u8_slice_mut().as_chunks_mut::<4>();
                        for (i, px) in pixels.iter_mut().enumerate() {
                            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                            let v = if noise { seed >> 16 } else { i as u32 / 3 };
                            *px = [
                                (v & 255).min(alpha) as u8,
                                (v >> 3 & 255).min(alpha) as u8,
                                (v >> 5 & 255).min(alpha) as u8,
                                alpha as u8,
                            ];
                        }
                        pixmap.set_may_have_transparency(alpha < 255);
                        let read = |png: &[u8]| image::load_from_memory(png).unwrap();
                        let old = read(&pixmap.clone().into_png().unwrap());
                        let new = read(&encode(pixmap).unwrap());
                        assert_eq!(old, new, "{width}x{height} alpha {alpha} noise {noise}");
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn points_convert_to_world_px() {
        assert_eq!(pt_to_px(612.0), 816.0);
        assert_eq!(pt_to_px(792.0), 1056.0);
    }

    #[test]
    fn scale_buckets_clamp_and_floor() {
        // Letter page at 816x1056 world px.
        assert_eq!(scale_bucket(1.0, 816.0, 1056.0), 100);
        assert_eq!(scale_bucket(2.0, 816.0, 1056.0), 200);
        assert_eq!(scale_bucket(1.37, 816.0, 1056.0), 135);
        assert_eq!(scale_bucket(f64::NAN, 816.0, 1056.0), 100);
        assert_eq!(scale_bucket(0.0, 816.0, 1056.0), 5);
        // 4096 / 1056 = 3.87: capped below the 4x maximum.
        assert_eq!(scale_bucket(100.0, 816.0, 1056.0), 385);
        // The largest allowed page still gets a non-zero scale.
        let side = pt_to_px(MAX_SIDE_PT);
        let b = scale_bucket(1.0, side, side);
        assert_eq!(b, 20);
        let (w, h) = pixel_size(MAX_SIDE_PT, MAX_SIDE_PT, b);
        assert!(w <= 4096 && h <= 4096 && w > 0);
        for req in [0.3, 1.0, 2.0, 3.9, 4.0, 50.0] {
            let b = scale_bucket(req, 816.0, 1056.0);
            let (w, h) = pixel_size(612.0, 792.0, b);
            assert!(w <= 4096 && h <= 4096, "{req}");
            assert_eq!(b % SCALE_STEP, 0);
        }
        assert_eq!(pixel_size(612.0, 792.0, 100), (816, 1056));
    }

    #[test]
    fn page_limits() {
        assert!(page_size_ok(612.0, 792.0));
        assert!(page_size_ok(MAX_SIDE_PT, 1.0));
        assert!(!page_size_ok(MAX_SIDE_PT + 1.0, 1.0));
        assert!(!page_size_ok(0.0, 10.0));
        assert!(!page_size_ok(f64::INFINITY, 10.0));
    }

    #[test]
    fn lru_evicts_least_recent_within_the_budget() {
        let mut l: Lru<&str, u8> = Lru::new(10);
        l.insert("a", 1, 4);
        l.insert("b", 2, 4);
        assert_eq!(l.get(&"a"), Some(1)); // b is now the oldest
        l.insert("c", 3, 4);
        assert_eq!(l.get(&"b"), None);
        assert_eq!((l.get(&"a"), l.get(&"c")), (Some(1), Some(3)));
        assert_eq!(l.used(), 8);
        // Too big for the whole budget: not kept, nothing evicted.
        l.insert("huge", 9, 11);
        assert_eq!((l.len(), l.get(&"huge")), (2, None));
        // Re-inserting a key replaces its cost.
        l.insert("a", 7, 2);
        assert_eq!((l.used(), l.get(&"a")), (6, Some(7)));
        // The entry cap evicts by count even within the byte budget.
        let mut capped: Lru<u32, ()> = Lru::new(100).with_max_len(2);
        for k in 0..3 {
            capped.insert(k, (), 1);
        }
        assert_eq!(
            (capped.len(), capped.get(&0), capped.get(&2)),
            (2, None, Some(()))
        );
        let mut one: Lru<u32, ()> = Lru::new(1);
        one.insert(1, (), 1);
        one.insert(2, (), 1);
        assert_eq!((one.len(), one.get(&1), one.get(&2)), (1, None, Some(())));
        assert!(!one.is_empty());
    }
}
