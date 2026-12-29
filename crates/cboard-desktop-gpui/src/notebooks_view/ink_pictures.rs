//! The pen ink of a page drawn once, off the UI thread, into a picture that a frame only places.
//! Paths are what shows whenever there is no picture that holds.

use super::*;
use cboard_export::tiny_skia as sk;
use gpui_kit::{App, RenderImage, WeakEntity};
use std::time::Duration;

/// How long zoom, scale and strokes must stand still before a picture is made.
const QUIET: Duration = Duration::from_millis(400);
/// With more than `MANY` strokes not in the picture, it is made after this long all the same.
const BEHIND: Duration = Duration::from_secs(2);
const MANY: usize = 200;
/// A larger picture (a page zoomed far in) is not made: the layer stays paths.
const MAX_PICTURE: usize = 32 << 20;
const BUDGET: usize = 96 << 20;
/// Device px. A longer picture may not fit in one GPU texture.
const MAX_SIDE: f32 = 8192.0;

/// Page id, and whether it is the thumbnail.
type Slot = (String, bool);

/// What a picture is made from.
#[derive(Clone, Copy, PartialEq)]
struct Wish {
    /// Zoom and scale factor, as bits.
    at: [u32; 2],
    /// Device px.
    size: (u32, u32),
    /// The first `n` strokes, whose chained hash is `mark`.
    n: usize,
    mark: u64,
}

impl Wish {
    fn bytes(&self) -> usize {
        (self.size.0 as usize)
            .saturating_mul(self.size.1 as usize)
            .saturating_mul(4)
    }

    /// How many of the strokes wanted by `now` this picture shows: all of its own, or none.
    fn covers(&self, now: &Wish, marks: &[u64]) -> usize {
        let held = self.n.checked_sub(1).and_then(|i| marks.get(i));
        if self.at == now.at && self.size == now.size && held == Some(&self.mark) {
            self.n
        } else {
            0
        }
    }
}

struct Entry {
    picture: Option<(Wish, Arc<RenderImage>)>,
    wish: Wish,
    /// The chained hashes of the strokes now wanted.
    marks: Arc<[u64]>,
    /// When `wish` last changed, and since when the picture has lacked strokes.
    since: Instant,
    behind: Option<Instant>,
    /// Not to be tried again.
    failed: Option<Wish>,
    /// The last frame it was near the view.
    used: u64,
}

#[derive(Default)]
pub(super) struct InkPictures {
    slots: HashMap<Slot, Entry>,
    frame: u64,
    /// One raster at a time.
    running: bool,
    /// The earliest pending wake-up.
    timer: Option<Instant>,
    #[cfg(test)]
    pub(super) panic_next: bool,
    /// Every upload of a picture fails.
    #[cfg(test)]
    pub(super) fail_uploads: bool,
}

pub(super) type Pictures = Rc<RefCell<InkPictures>>;

impl InkPictures {
    /// Before a frame: lets go of the pictures of pages that are gone, and of thumbnails while the
    /// strip is closed.
    pub(super) fn begin(&mut self, pages: &[Page], strip_open: bool) -> Vec<Arc<RenderImage>> {
        self.frame += 1;
        let mut out = Vec::new();
        self.slots.retain(|(page, thumb), e| {
            let keep = pages.iter().any(|p| &p.id == page) && (strip_open || !thumb);
            if !keep {
                out.extend(e.picture.take().map(|p| p.1));
            }
            keep
        });
        out
    }

    pub(super) fn drain(&mut self) -> Vec<Arc<RenderImage>> {
        self.slots
            .drain()
            .filter_map(|(_, e)| Some(e.picture?.1))
            .collect()
    }

    pub(super) fn bytes(&self) -> usize {
        self.slots
            .values()
            .filter_map(|e| Some(e.picture.as_ref()?.0.bytes()))
            .sum()
    }

    /// Whether `more` bytes for `slot` fit beside the pictures now in view.
    fn fits(&self, slot: &Slot, more: usize) -> bool {
        let shown: usize = self
            .slots
            .iter()
            .filter(|(k, e)| *k != slot && e.used + 1 >= self.frame)
            .filter_map(|(_, e)| Some(e.picture.as_ref()?.0.bytes()))
            .sum();
        more <= MAX_PICTURE && shown + more <= BUDGET
    }

    /// Lets go of the pictures unused longest until within the budget, never of `keep`.
    fn evict(&mut self, keep: &Slot) -> Vec<Arc<RenderImage>> {
        let mut out = Vec::new();
        while self.bytes() > BUDGET {
            let oldest = self
                .slots
                .iter_mut()
                .filter(|(k, e)| *k != keep && e.picture.is_some())
                .min_by_key(|(_, e)| e.used);
            let Some((_, e)) = oldest else { break };
            out.extend(e.picture.take().map(|p| p.1));
        }
        out
    }
}

/// The chained hash of everything each stroke paints.
fn marks(strokes: &[PaintStroke]) -> Arc<[u64]> {
    let mut h = DefaultHasher::new();
    strokes
        .iter()
        .map(|s| {
            s.pts.len().hash(&mut h);
            for &(x, y) in &s.pts {
                (x.to_bits(), y.to_bits()).hash(&mut h);
            }
            s.width.to_bits().hash(&mut h);
            for c in [s.color.h, s.color.s, s.color.l, s.color.a] {
                c.to_bits().hash(&mut h);
            }
            h.finish()
        })
        .collect()
}

/// The pen strokes as [paint_ink] draws them, from their exact points, as straight-alpha BGRA (what
/// GPUI's sprite blending takes). `None` when a picture could not show what paths would.
fn raster(strokes: &[PaintStroke], zoom: f32, scale: f32, size: (u32, u32)) -> Option<Vec<u8>> {
    let mut map = sk::Pixmap::new(size.0, size.1)?;
    let k = zoom * scale;
    for s in strokes {
        // A stroke with a point that is not a number is not painted as a path either.
        if s.pts.iter().any(|p| !p.0.is_finite() || !p.1.is_finite()) {
            continue;
        }
        let far = |v: f32| (v * k).abs() > 1e6;
        if s.pts.iter().any(|p| far(p.0) || far(p.1)) || far(s.width) {
            return None;
        }
        let Some(&(x, y)) = s.pts.first() else {
            continue;
        };
        let width = (s.width * zoom).max(1.0) * scale;
        let c = s.color.to_rgb();
        let mut paint = sk::Paint {
            anti_alias: true,
            ..Default::default()
        };
        paint.set_color(sk::Color::from_rgba(c.r, c.g, c.b, c.a)?);
        let mut b = sk::PathBuilder::new();
        let at = sk::Transform::identity();
        if s.pts.len() == 1 {
            b.push_circle(x * k, y * k, width / 2.0);
            if let Some(path) = b.finish() {
                map.fill_path(&path, &paint, sk::FillRule::Winding, at, None);
            }
            continue;
        }
        b.move_to(x * k, y * k);
        for &(x, y) in &s.pts[1..] {
            b.line_to(x * k, y * k);
        }
        // Miter joins, limit 4, butt caps: the defaults of GPUI's path builder.
        let stroke = sk::Stroke {
            width,
            ..Default::default()
        };
        if let Some(path) = b.finish() {
            map.stroke_path(&path, &paint, &stroke, at, None);
        }
    }
    let mut data = map.take();
    for px in data.as_chunks_mut::<4>().0 {
        let a = u32::from(px[3]);
        px.swap(0, 2);
        if a > 0 && a < 255 {
            for c in &mut px[..3] {
                *c = (u32::from(*c) * 255 / a).min(255) as u8;
            }
        }
    }
    Some(data)
}

#[cfg(test)]
thread_local! {
    /// The pictures painted: whether a thumbnail, and how many strokes each shows. Those strokes
    /// are not painted as paths, so they are not in `PAINTED_INK`.
    pub(super) static PICTURED: RefCell<Vec<(bool, usize)>> = RefCell::default();
}

/// Paints the pen layer of a page: its picture where that holds, and as paths whatever it does not
/// show. Starts the next picture when one is due.
///
/// INV: a picture is shown only while its strokes are still, exactly, the first ones of the layer.
#[allow(clippy::too_many_arguments)]
pub(super) fn paint(
    pictures: &Pictures,
    view: &WeakEntity<NotebooksView>,
    slot: Slot,
    page: (f64, f64),
    bounds: Bounds<Pixels>,
    window: &mut Window,
    cx: &mut App,
    layer: &InkLayer,
    zoom: f32,
    eps: f32,
) {
    let scale = window.scale_factor();
    let side = |v: f64| {
        let px = (v as f32 * zoom * scale).ceil();
        (1.0..=MAX_SIDE).contains(&px).then_some(px as u32)
    };
    let (Some(w), Some(h)) = (side(page.0), side(page.1)) else {
        return paint_layer(bounds, window, layer, 0, zoom, eps);
    };
    if layer.strokes.is_empty() {
        return;
    }
    let marks = Arc::clone(layer.marks.get_or_init(|| marks(&layer.strokes)));
    let wish = Wish {
        at: [zoom.to_bits(), scale.to_bits()],
        size: (w, h),
        n: marks.len(),
        mark: marks[marks.len() - 1],
    };
    let now = cx.background_executor().now();
    // On screen, or within one window height of it.
    let tall = window.viewport_size().height;
    let near = bounds.origin.y < tall + tall && bounds.origin.y + bounds.size.height > -tall;

    let mut all = pictures.borrow_mut();
    let frame = all.frame;
    let e = all.slots.entry(slot.clone()).or_insert_with(|| Entry {
        picture: None,
        wish,
        marks: Arc::clone(&marks),
        since: now,
        behind: None,
        failed: None,
        used: 0,
    });
    if e.wish != wish {
        (e.wish, e.since) = (wish, now);
    }
    e.marks = Arc::clone(&marks);
    if near {
        e.used = frame;
    }
    let shown = e.picture.as_ref().and_then(|(held, image)| {
        let n = held.covers(&wish, &marks);
        (n > 0).then(|| (n, Arc::clone(image)))
    });
    let from = shown.as_ref().map_or(0, |s| s.0);
    let mut start = false;
    let mut wake = None;
    if from == wish.n {
        e.behind = None;
    } else {
        let behind = *e.behind.get_or_insert(now);
        let mut due = e.since + QUIET;
        if wish.n - from > MANY {
            due = due.min(behind + BEHIND);
        }
        if near && e.failed != Some(wish) && all.fits(&slot, wish.bytes()) {
            if now < due {
                wake = Some(due);
            } else {
                // A raster under way repaints when it ends.
                start = !all.running;
            }
        }
    }
    if start {
        all.running = true;
    }
    if let Some(due) = wake.filter(|&due| all.timer.is_none_or(|t| due < t)) {
        all.timer = Some(due);
        let (pictures, view) = (Rc::clone(pictures), view.clone());
        let wait = cx.background_executor().timer(due - now);
        cx.spawn(async move |cx| {
            wait.await;
            let _ = view.update(cx, |_, cx| {
                pictures.borrow_mut().timer = None;
                cx.notify();
            });
        })
        .detach();
    }
    #[cfg(test)]
    let panics = start && std::mem::take(&mut all.panic_next);
    drop(all);

    if start {
        let strokes = Arc::clone(&layer.strokes);
        let job = cx.background_executor().spawn(async move {
            // A raster that panics is one that failed: the paths stay.
            std::panic::catch_unwind(move || {
                #[cfg(test)]
                assert!(!panics, "a raster made to fail");
                let data = raster(&strokes, zoom, scale, wish.size)?;
                let buffer = image::RgbaImage::from_raw(wish.size.0, wish.size.1, data)?;
                Some(Arc::new(RenderImage::new(vec![image::Frame::new(buffer)])))
            })
            .ok()
            .flatten()
        });
        let (pictures, view, slot) = (Rc::clone(pictures), view.clone(), slot.clone());
        cx.spawn(async move |cx| {
            let image = job.await;
            let _ = view.update(cx, |_, cx| {
                let mut all = pictures.borrow_mut();
                all.running = false;
                cx.notify();
                // The slot may be gone, or want something else by now.
                let Some(e) = all.slots.get_mut(&slot) else {
                    return;
                };
                let Some(image) = image else {
                    e.failed = Some(wish);
                    return;
                };
                if wish.covers(&e.wish, &e.marks) == 0 {
                    return;
                }
                if let Some((_, old)) = e.picture.replace((wish, image)) {
                    cx.drop_image(old, None);
                }
                for old in all.evict(&slot) {
                    cx.drop_image(old, None);
                }
            });
        })
        .detach();
    }

    if let Some((_, image)) = shown {
        // On the device pixel grid, so that it is not blurred.
        let snap = |v: Pixels| px((f32::from(v) * scale).round() / scale);
        let place = Bounds::new(
            point(snap(bounds.origin.x), snap(bounds.origin.y)),
            gpui_kit::size(px(w as f32 / scale), px(h as f32 / scale)),
        );
        #[cfg(test)]
        let refused = pictures.borrow().fail_uploads;
        #[cfg(not(test))]
        let refused = false;
        if refused
            || window
                .paint_image(place, place, Default::default(), image.clone(), 0, false)
                .is_err()
        {
            // Let go of it, and do not make it again for the same wish.
            if let Some(e) = pictures.borrow_mut().slots.get_mut(&slot) {
                e.picture = None;
                e.failed = Some(wish);
            }
            cx.drop_image(image, Some(window));
            return paint_layer(bounds, window, layer, 0, zoom, eps);
        }
        #[cfg(test)]
        PICTURED.with_borrow_mut(|p| p.push((slot.1, from)));
    }
    paint_layer(bounds, window, layer, from, zoom, eps);
}

#[cfg(test)]
mod tests;
