use super::*;
use crate::notebooks_view::tests::{inked, line, wave};
use gpui_kit::{base::Root, test::TestWindowExt, TestAppContext};

type Handle = gpui_kit::WindowHandle<Root>;

/// What one frame showed of the page's pen ink (not the thumbnail's).
#[derive(Debug, PartialEq)]
struct Shown {
    pictured: usize,
    paths: usize,
}

struct Page1 {
    window: Handle,
    view: Entity<NotebooksView>,
}

/// Strokes near the top of the page, so all of them are in view.
fn strokes(n: usize) -> Vec<Stroke> {
    (0..n)
        .map(|i| {
            let pts: Vec<(f64, f64)> = wave(i)
                .iter()
                .map(|&(x, y)| (x + 10.0, y + (i % 50) as f64))
                .collect();
            line(&format!("k{i}"), &pts, 2.0, false)
        })
        .collect()
}

impl Page1 {
    fn new(cx: &mut TestAppContext, n: usize) -> Self {
        let (window, view) = inked(cx, 0);
        let it = Self { window, view };
        it.change(cx, |v| v.state.pages[0].strokes = strokes(n));
        it
    }

    fn change(&self, cx: &mut TestAppContext, f: impl FnOnce(&mut NotebooksView)) {
        cx.update(|cx| {
            self.view.update(cx, |v, cx| {
                f(v);
                cx.notify();
            })
        });
    }

    fn frame(&self, cx: &mut TestAppContext) -> Shown {
        cx.update_window(self.window.into(), |_, window, cx| {
            take_painted_ink_for_test();
            PICTURED.take();
            window.render_frame(cx);
            let left = window.find("nb-page-scroll").bounds().origin.x;
            Shown {
                pictured: PICTURED.take().iter().filter(|p| !p.0).map(|p| p.1).sum(),
                paths: take_painted_ink_for_test()
                    .iter()
                    .filter(|i| i.points[0].x >= left)
                    .count(),
            }
        })
        .unwrap()
    }

    /// Lets `ms` pass, with the work it sets off, and draws.
    fn after(&self, cx: &mut TestAppContext, ms: u64) -> Shown {
        self.frame(cx);
        cx.executor().advance_clock(Duration::from_millis(ms));
        cx.run_until_parked();
        self.frame(cx)
    }

    /// Until the page and the thumbnail have their pictures.
    fn settle(&self, cx: &mut TestAppContext) -> Shown {
        for _ in 0..4 {
            self.after(cx, 450);
        }
        self.frame(cx)
    }

    fn bytes(&self, cx: &mut TestAppContext) -> usize {
        cx.update(|cx| self.view.read(cx).ink_pictures.borrow().bytes())
    }
}

fn all(pictured: usize) -> Shown {
    Shown { pictured, paths: 0 }
}

fn paths(paths: usize) -> Shown {
    Shown { pictured: 0, paths }
}

#[gpui_kit::test]
fn a_picture_is_made_after_400_ms_of_quiet(cx: &mut TestAppContext) {
    let page = Page1::new(cx, 5);
    assert_eq!(page.frame(cx), paths(5));
    assert_eq!(page.after(cx, 390), paths(5));
    page.after(cx, 20);
    assert_eq!(page.settle(cx), all(5));
    take_built_paths_for_test();
    page.frame(cx);
    assert_eq!(take_built_paths_for_test(), 0);
}

#[gpui_kit::test]
fn a_new_stroke_is_the_only_path_until_the_next_picture(cx: &mut TestAppContext) {
    let page = Page1::new(cx, 5);
    page.settle(cx);
    page.change(cx, |v| v.state.pages[0].strokes = strokes(6));
    assert_eq!(
        page.frame(cx),
        Shown {
            pictured: 5,
            paths: 1
        }
    );
    assert_eq!(page.settle(cx), all(6));
}

#[gpui_kit::test]
fn no_frame_shows_ink_from_before_a_change(cx: &mut TestAppContext) {
    type Change = fn(&mut NotebooksView);
    let changes: [(&str, Change, usize); 10] = [
        ("erase", |v| drop(v.state.pages[0].strokes.remove(1)), 3),
        ("move", |v| v.state.pages[0].strokes[1].x += 5.0, 4),
        (
            "points",
            |v| v.state.pages[0].strokes[1].samples[30].y += 9.0,
            4,
        ),
        (
            "recolour",
            |v| v.state.pages[0].strokes[1].color = "#ff0000".into(),
            4,
        ),
        (
            "width",
            |v| v.state.pages[0].strokes[1].stroke_width = 6.0,
            4,
        ),
        (
            "to highlighter",
            |v| v.state.pages[0].strokes[1].highlighter = true,
            4,
        ),
        ("reorder", |v| v.state.pages[0].strokes.swap(0, 1), 4),
        (
            "hide",
            |v| {
                v.eraser.erased.insert("k1".into());
            },
            3,
        ),
        (
            "drag",
            |v| {
                let page = v.state.pages[0].id.clone();
                v.selection = Some(Selection {
                    page: page.clone(),
                    ids: vec!["k1".into()],
                });
                v.gesture = Some(Gesture::MoveSel {
                    page,
                    from: (0.0, 0.0),
                    delta: (30.0, 0.0),
                });
            },
            4,
        ),
        ("zoom", |v| v.zoom *= 0.8, 4),
    ];
    for (name, change, left) in changes {
        let page = Page1::new(cx, 4);
        assert_eq!(page.settle(cx), all(4), "{name}");
        page.change(cx, change);
        assert_eq!(page.frame(cx), paths(left), "{name}");
    }
}

#[gpui_kit::test]
fn undo_and_another_notebook_get_their_own_ink(cx: &mut TestAppContext) {
    let page = Page1::new(cx, 4);
    page.settle(cx);
    page.change(cx, |v| drop(v.state.pages[0].strokes.pop()));
    page.settle(cx);
    // Undo: the picture of three is a true beginning of the four.
    page.change(cx, |v| v.state.pages[0].strokes = strokes(4));
    assert_eq!(
        page.frame(cx),
        Shown {
            pictured: 3,
            paths: 1
        }
    );
    page.change(cx, |v| v.state.pages[0].id = "another".into());
    assert_eq!(page.frame(cx), paths(4));
    assert_eq!(page.bytes(cx), 0, "the gone page's pictures are freed");
}

#[gpui_kit::test]
fn many_missing_strokes_do_not_wait_past_two_seconds(cx: &mut TestAppContext) {
    let page = Page1::new(cx, 1);
    page.settle(cx);
    // A stroke every 300 ms is never quiet.
    let mut last = paths(0);
    for n in 210..219 {
        page.change(cx, |v| v.state.pages[0].strokes = strokes(n));
        last = page.after(cx, 300);
    }
    assert!(last.pictured > 200, "{last:?}");
}

#[gpui_kit::test]
fn a_picture_of_what_is_no_longer_wanted_is_dropped(cx: &mut TestAppContext) {
    let page = Page1::new(cx, 4);
    page.frame(cx);
    cx.executor().advance_clock(Duration::from_millis(450));
    // The raster starts with this frame and has not run yet.
    page.frame(cx);
    page.change(cx, |v| drop(v.state.pages[0].strokes.remove(0)));
    page.frame(cx);
    cx.run_until_parked();
    assert_eq!(page.frame(cx), paths(3));
    assert_eq!(page.settle(cx), all(3));
}

#[gpui_kit::test]
fn what_cannot_be_rastered_stays_paths(cx: &mut TestAppContext) {
    let page = Page1::new(cx, 3);
    cx.update(|cx| page.view.read(cx).ink_pictures.borrow_mut().panic_next = true);
    let shown = page.settle(cx);
    assert!(shown.pictured + shown.paths == 3, "{shown:?}");
    let failed = cx.update(|cx| {
        let all = page.view.read(cx).ink_pictures.borrow();
        all.slots.values().filter(|e| e.failed.is_some()).count()
    });
    assert_eq!(failed, 1, "the raster that panicked is not tried again");
    // Coordinates no picture can hold.
    page.change(cx, |v| v.state.pages[0].strokes[0].samples[5].x = 1e30);
    assert_eq!(page.settle(cx), paths(3));
    // Not a number: that stroke is not painted, the others are.
    page.change(cx, |v| v.state.pages[0].strokes[0].samples[5].x = f64::NAN);
    assert_eq!(page.settle(cx), all(3));
    for bad in [0.0, f64::NAN, 1e30] {
        page.change(cx, |v| v.state.pages[0].w = bad);
        assert_eq!(page.settle(cx).pictured, 0, "{bad}");
    }
}

#[gpui_kit::test]
fn a_picture_too_large_is_not_made_and_a_closed_strip_keeps_no_thumbnails(cx: &mut TestAppContext) {
    let page = Page1::new(cx, 3);
    page.settle(cx);
    let both = page.bytes(cx);
    page.change(cx, |v| v.strip_open = false);
    page.frame(cx);
    assert!(page.bytes(cx) < both);
    page.change(cx, |v| v.zoom = 4.0);
    assert_eq!(page.settle(cx).pictured, 0);
}

#[test]
fn eviction_takes_the_longest_unused_and_keeps_within_the_budget() {
    let entry = |used| {
        let wish = Wish {
            at: [0; 2],
            size: (2048, 3840),
            n: 1,
            mark: 0,
        };
        let pixel = image::RgbaImage::new(1, 1);
        Entry {
            picture: Some((
                wish,
                Arc::new(RenderImage::new(vec![image::Frame::new(pixel)])),
            )),
            wish,
            marks: Arc::from([]),
            since: Instant::now(),
            behind: None,
            failed: None,
            used,
        }
    };
    let mut all = InkPictures::default();
    for (id, used) in [("a", 3), ("b", 1), ("c", 2), ("d", 4)] {
        all.slots.insert((id.into(), false), entry(used));
    }
    assert_eq!(all.evict(&("b".into(), false)).len(), 1);
    assert!(all.bytes() <= BUDGET);
    assert!(all.slots[&("c".into(), false)].picture.is_none());
    all.frame = 2;
    assert!(
        !all.fits(&("e".into(), false), 31 << 20),
        "shown pictures are not pushed out"
    );
    assert!(
        !all.fits(&("e".into(), false), 33 << 20),
        "over the size of one"
    );
}

/// Full inside the outline and empty outside it, for a wavy line at several widths.
#[test]
fn the_picture_covers_the_stroke_outline_and_no_more() {
    let pts: Vec<(f32, f32)> = (0..60)
        .map(|p| (10.0 + p as f32 * 1.37, 30.0 + 15.0 * (p as f32 * 0.2).sin()))
        .collect();
    for width in [0.2, 2.0, 8.0] {
        let (zoom, scale) = (0.9, 2.0);
        let stroke = PaintStroke {
            pts: pts.clone(),
            width,
            color: hex(0x111111),
            highlighter: false,
        };
        let data = raster(&[stroke], zoom, scale, (200, 120)).unwrap();
        let k = zoom * scale;
        let half = (width * zoom).max(1.0) * scale / 2.0;
        let (mut inside, mut outside) = (0, 0);
        for y in 0..120 {
            for x in 0..200 {
                let (cx, cy) = (x as f32 + 0.5, y as f32 + 0.5);
                let near = pts
                    .windows(2)
                    .map(|w| {
                        let (ax, ay) = (w[0].0 * k, w[0].1 * k);
                        let (dx, dy) = (w[1].0 * k - ax, w[1].1 * k - ay);
                        let t = (((cx - ax) * dx + (cy - ay) * dy) / (dx * dx + dy * dy))
                            .clamp(0.0, 1.0);
                        (cx - ax - t * dx).hypot(cy - ay - t * dy)
                    })
                    .fold(f32::MAX, f32::min);
                let end = [pts[0], pts[59]]
                    .iter()
                    .any(|p| (cx - p.0 * k).hypot(cy - p.1 * k) < half + 1.0);
                let alpha = data[(y * 200 + x) * 4 + 3];
                if near < half - 0.75 && !end {
                    inside += 1;
                    assert!(alpha >= 250, "{width}: hole at {x},{y}: {alpha}");
                } else if near > half * 1.2 + 1.0 {
                    outside += 1;
                    assert_eq!(alpha, 0, "{width}: ink at {x},{y}");
                }
            }
        }
        assert!(outside > 1000 && (width < 1.0 || inside > 100));
    }
}

#[gpui_kit::test]
fn the_paint_signature_follows_everything_a_stroke_paints(cx: &mut TestAppContext) {
    let page = Page1::new(cx, 2);
    let base = cx.update(|cx| page.view.read(cx).state.pages[0].clone());
    let none = HashSet::new();
    type Change = fn(&mut Page);
    let changes: [(&str, Change); 9] = [
        ("x", |p| p.strokes[0].x += 1.0),
        ("colour", |p| p.strokes[0].color = "#ff0000".into()),
        ("width", |p| p.strokes[0].stroke_width += 1.0),
        ("highlighter", |p| p.strokes[0].highlighter = true),
        ("point", |p| p.strokes[0].samples[9].x += 1.0),
        ("pressure", |p| p.strokes[0].samples[9].p = 0.9),
        ("point count", |p| {
            p.strokes[0].samples.pop();
        }),
        ("reorder", |p| p.strokes.swap(0, 1)),
        ("page size", |p| p.w += 1.0),
    ];
    let same: Vec<&str> = changes
        .into_iter()
        .filter(|(_, change)| {
            let mut changed = base.clone();
            change(&mut changed);
            paint_signature(&changed, &none) == paint_signature(&base, &none)
        })
        .map(|c| c.0)
        .collect();
    assert_eq!(same, Vec::<&str>::new());
}

#[gpui_kit::test]
fn a_picture_longer_than_a_texture_is_not_made(cx: &mut TestAppContext) {
    let page = Page1::new(cx, 3);
    // 400 x 17000 device px: within the byte limit. The thumbnail would be within both.
    page.change(cx, |v| {
        v.strip_open = false;
        let px = v.zoom * 2.0;
        (v.state.pages[0].w, v.state.pages[0].h) = (f64::from(399.5 / px), f64::from(16999.5 / px));
    });
    page.frame(cx);
    cx.executor().advance_clock(Duration::from_millis(450));
    // A raster would start with this frame and not yet have run.
    assert_eq!(page.frame(cx), paths(3));
    assert!(!cx.update(|cx| page.view.read(cx).ink_pictures.borrow().running));
}

#[gpui_kit::test]
fn a_failed_upload_leaves_paths_and_is_not_tried_again(cx: &mut TestAppContext) {
    let page = Page1::new(cx, 3);
    let fail = |cx: &mut TestAppContext, on| {
        cx.update(|cx| page.view.read(cx).ink_pictures.borrow_mut().fail_uploads = on)
    };
    fail(cx, true);
    assert_eq!(page.settle(cx), paths(3));
    assert_eq!(page.bytes(cx), 0);
    fail(cx, false);
    cx.executor().advance_clock(Duration::from_millis(450));
    assert_eq!(page.frame(cx), paths(3));
    assert!(!cx.update(|cx| page.view.read(cx).ink_pictures.borrow().running));
    assert_eq!(page.settle(cx), paths(3), "the same wish");
    page.change(cx, |v| v.state.pages[0].strokes = strokes(4));
    assert_eq!(page.settle(cx), all(4));
}
