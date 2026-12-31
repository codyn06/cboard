//! Own ink is not read back: against the real embedded server.

use super::*;
use crate::{
    api::faults::{Fault, Faults},
    notebooks_model::create_notebook_ops,
    runtime::EmbeddedServer,
};
use gpui_kit::{base::Root, size, TestAppContext};
use serde_json::json;
use std::{sync::Arc, time::Duration};

fn until(cx: &mut TestAppContext, what: &str, mut done: impl FnMut(&mut TestAppContext) -> bool) {
    let started = std::time::Instant::now();
    loop {
        cx.run_until_parked();
        if done(cx) {
            return;
        }
        assert!(started.elapsed().as_secs() < 40, "{what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

struct Served {
    view: Entity<NotebooksView>,
    faults: Faults,
    other: ApiClient,
    rt: tokio::runtime::Runtime,
    project: String,
    nb: String,
    _server: EmbeddedServer,
    _data: tempfile::TempDir,
}

impl Served {
    fn open(cx: &mut TestAppContext) -> Self {
        cx.executor().allow_parking();
        cx.update(gpui_kit::init);
        let data = tempfile::tempdir().unwrap();
        let server = EmbeddedServer::start_without_background(data.path(), Some(0)).unwrap();
        let other = ApiClient::new(server.base_url.clone()).unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (project, nb) = rt.block_on(async {
            let project = other.create_project("Notes", "private").await.unwrap().id;
            let reply = other
                .write_scene_ops(&project, create_notebook_ops("A"))
                .await
                .unwrap();
            let nb = reply.created[0].node_id.clone();
            (project, nb)
        });
        let faults = Faults::before(&server.base_url);
        let api = Arc::new(ApiClient::new(faults.base_url.clone()).unwrap());
        let mut view = None;
        cx.open_window(size(px(960.), px(640.)), |window, cx| {
            let v = cx.new(|cx| {
                let open = NotebookSelection {
                    notebook: Some(nb.clone()),
                    page: None,
                };
                NotebooksView::new(Some(api), project.clone(), open, None, window, cx)
            });
            view = Some(v.clone());
            Root::new(v, window, cx)
        });
        let this = Self {
            view: view.expect("view built"),
            faults,
            other,
            rt,
            project,
            nb,
            _server: server,
            _data: data,
        };
        this.settle(cx);
        this
    }

    fn settle(&self, cx: &mut TestAppContext) {
        until(cx, "never idle", |cx| {
            self.view.read_with(cx, |v, _| {
                !v.state.pages.is_empty()
                    && v.writes_in_flight == 0
                    && v.list_task.is_none()
                    && v.pages_task.is_none()
                    && v.queued_replay.is_none()
                    && !v.replaying
            })
        });
    }

    fn edit<R>(
        &self,
        cx: &mut TestAppContext,
        f: impl FnOnce(&mut NotebooksView, &mut Context<NotebooksView>) -> R,
    ) -> R {
        self.view.update(cx, f)
    }

    /// (list reads, page reads) begun so far.
    fn reads(&self, cx: &mut TestAppContext) -> (u64, u64) {
        self.view.read_with(cx, |v, _| (v.list_gen, v.pages_gen))
    }

    fn seen(&self, cx: &mut TestAppContext) -> u64 {
        self.view
            .read_with(cx, |v, _| v.seen.pages.as_ref().unwrap().1)
    }

    fn ids(&self, cx: &mut TestAppContext) -> Vec<String> {
        self.view.read_with(cx, |v, _| {
            let hidden = &v.eraser.erased;
            v.state.pages[0]
                .strokes
                .iter()
                .filter(|s| !hidden.contains(&s.id))
                .map(|s| s.id.clone())
                .collect()
        })
    }

    /// Pen-down, move, pen-up at height `y` of the first page.
    fn draw(&self, cx: &mut TestAppContext, y: f64) {
        self.edit(cx, |v, cx| draw(v, y, cx));
    }

    fn erase(&self, cx: &mut TestAppContext, ids: &[String]) {
        self.edit(cx, |v, cx| {
            for id in ids {
                v.eraser.hit(id);
            }
            v.gesture = Some(Gesture::Erase {
                page: v.state.pages[0].id.clone(),
                last: (0.0, 0.0),
            });
            v.pointer_up(Point::default(), cx);
        });
    }

    /// Another client writes to the first page; returns the revision after it.
    fn other_writes(&self, cx: &mut TestAppContext) -> u64 {
        let page = self.view.read_with(cx, |v, _| v.state.pages[0].id.clone());
        let ops = json!([{"op": "create", "kind": "InkLayer", "parent": page, "client_id": "l"},
            {"op": "create", "kind": "InkStroke", "parent": "$l", "meta": {"v": 1, "x": 1.0,
             "y": 1.0, "w": 1.0, "h": 1.0, "points": [0.0, 0.0, 0.5, 1.0, 1.0, 0.5],
             "stroke_width": 2.0, "color": "#111111", "tool": "pen"}}]);
        let reply = self
            .rt
            .block_on(self.other.write_scene_ops(&self.project, ops));
        reply.unwrap().revision.unwrap()
    }

    /// The stroke ids a fresh read of the notebook has.
    fn saved(&self) -> Vec<String> {
        let scene = self
            .rt
            .block_on(self.other.fetch_notes_scene(&self.project, Some(&self.nb)))
            .unwrap();
        let pages = cboard_notes::notes::pages_of(&scene, &self.nb);
        pages[0].strokes.iter().map(|s| s.id.clone()).collect()
    }
}

fn draw(v: &mut NotebooksView, y: f64, cx: &mut Context<NotebooksView>) {
    let sample = |x| Sample { x, y, p: 0.5 };
    v.gesture = Some(Gesture::Draw {
        page: v.state.pages[0].id.clone(),
        samples: vec![sample(20.0), sample(60.0), sample(120.0)],
        highlighter: false,
        color: "#111111".to_owned(),
        width: 2.0,
    });
    v.pointer_up(Point::default(), cx);
}

#[gpui_kit::test]
fn an_own_stroke_is_shown_once_and_not_read(cx: &mut TestAppContext) {
    let s = Served::open(cx);
    let before = s.reads(cx);
    s.draw(cx, 40.0);
    s.settle(cx);
    let shown = s.ids(cx);
    assert_eq!(shown, s.saved());
    assert_eq!(shown.len(), 1);
    let now = s.seen(cx);
    s.edit(cx, |v, cx| v.changed(Some(now), cx));
    assert_eq!(s.reads(cx), before, "read its own stroke");
}

#[gpui_kit::test]
fn fast_strokes_and_an_erase_are_not_read(cx: &mut TestAppContext) {
    let s = Served::open(cx);
    let before = s.reads(cx);
    for y in [40.0, 80.0, 120.0] {
        s.draw(cx, y);
    }
    s.settle(cx);
    assert_eq!(s.ids(cx), s.saved());
    assert_eq!(s.ids(cx).len(), 3);
    let gone = s.ids(cx)[..2].to_vec();
    s.erase(cx, &gone);
    s.settle(cx);
    assert_eq!(s.ids(cx), s.saved());
    assert_eq!(s.ids(cx).len(), 1);
    assert!(s.view.read_with(cx, |v, _| v.eraser.erased.is_empty()));
    assert_eq!(s.reads(cx), before);
}

#[gpui_kit::test]
fn changed_before_the_reply_reads_nothing(cx: &mut TestAppContext) {
    let s = Served::open(cx);
    let before = s.reads(cx);
    let next = s.seen(cx) + 1;
    s.edit(cx, |v, cx| {
        draw(v, 40.0, cx);
        v.changed(Some(next), cx);
    });
    s.settle(cx);
    assert_eq!(s.reads(cx), before);
    assert_eq!(s.ids(cx), s.saved());
}

#[gpui_kit::test]
fn another_writers_change_is_read(cx: &mut TestAppContext) {
    let s = Served::open(cx);
    // Before an own stroke, unannounced: the reply's previous revision shows it.
    s.other_writes(cx);
    s.draw(cx, 40.0);
    s.settle(cx);
    assert_eq!(s.ids(cx), s.saved());
    assert_eq!(s.ids(cx).len(), 2);
    // After, announced; then announced again, which is covered.
    let r = s.other_writes(cx);
    s.edit(cx, |v, cx| v.changed(Some(r), cx));
    s.settle(cx);
    assert_eq!(s.ids(cx), s.saved());
    let before = s.reads(cx);
    s.edit(cx, |v, cx| v.changed(Some(r), cx));
    assert_eq!(s.reads(cx), before, "read a covered change");
    // Between: announced while an own write is under way.
    let r = s.other_writes(cx);
    s.edit(cx, |v, cx| {
        draw(v, 200.0, cx);
        v.changed(Some(r), cx);
    });
    s.settle(cx);
    assert_eq!(s.ids(cx), s.saved());
    assert_eq!(s.ids(cx).len(), 5);
}

#[gpui_kit::test]
fn a_change_with_no_number_and_a_reconnect_read(cx: &mut TestAppContext) {
    let s = Served::open(cx);
    for reconnect in [false, true] {
        let before = s.reads(cx);
        s.edit(cx, |v, cx| match reconnect {
            true => v.reconnected(cx),
            false => v.changed(None, cx),
        });
        s.settle(cx);
        assert_eq!(s.reads(cx), (before.0 + 1, before.1 + 1));
    }
}

#[gpui_kit::test]
fn an_unknown_revision_reads(cx: &mut TestAppContext) {
    let s = Served::open(cx);
    let before = s.reads(cx);
    s.edit(cx, |v, cx| {
        v.seen.pages = None;
        draw(v, 40.0, cx);
    });
    s.settle(cx);
    assert_eq!(s.reads(cx).1, before.1 + 1);
    assert_eq!(s.ids(cx), s.saved());
}

#[gpui_kit::test]
fn a_failed_write_takes_the_stroke_back(cx: &mut TestAppContext) {
    let s = Served::open(cx);
    s.draw(cx, 40.0);
    s.settle(cx);
    let kept = s.ids(cx);
    let before = s.reads(cx);
    s.faults.plan(&[Fault::Refuse]);
    s.erase(cx, &kept);
    s.settle(cx);
    assert_eq!(s.ids(cx), kept, "the erased stroke is back");
    assert_eq!(s.reads(cx).1, before.1 + 1);
}

#[gpui_kit::test]
fn undo_right_after_a_stroke_does_not_wait_for_a_read(cx: &mut TestAppContext) {
    let s = Served::open(cx);
    s.edit(cx, |v, cx| {
        draw(v, 40.0, cx);
        v.undo(cx);
    });
    s.settle(cx);
    assert!(s.ids(cx).is_empty(), "{:?}", s.ids(cx));
    assert!(s.saved().is_empty());
}

#[gpui_kit::test]
fn switching_notebook_during_a_write_reads_the_new_one(cx: &mut TestAppContext) {
    let s = Served::open(cx);
    let reply = s.rt.block_on(
        s.other
            .write_scene_ops(&s.project, create_notebook_ops("B")),
    );
    let b = reply.unwrap().created[0].node_id.clone();
    s.edit(cx, |v, cx| v.changed(None, cx));
    s.settle(cx);
    s.edit(cx, |v, cx| {
        draw(v, 40.0, cx);
        v.select_notebook(&b, cx);
    });
    s.settle(cx);
    assert!(s.ids(cx).is_empty());
    s.edit(cx, |v, cx| v.select_notebook(&s.nb, cx));
    s.settle(cx);
    assert_eq!(s.ids(cx), s.saved());
    assert_eq!(s.ids(cx).len(), 1);
}

impl Served {
    /// The held rows and the pages built from them equal a fresh read's, with nothing read.
    fn assert_holds_what_the_server_has(&self, cx: &mut TestAppContext, step: &str) {
        let (fresh, revision) = self
            .rt
            .block_on(read_pages(&self.other, &self.project, &self.nb))
            .unwrap();
        self.view.read_with(cx, |v, _| {
            let held = v.state.scene.as_ref().unwrap();
            assert_eq!(rows(held), rows(&fresh), "{step}");
            let pages = cboard_notes::notes::pages_of(&fresh, &self.nb);
            assert_eq!(
                format!("{:?}", v.state.pages),
                format!("{pages:?}"),
                "{step}"
            );
            assert_eq!(v.seen.pages.as_ref().map(|s| s.1), revision, "{step}");
        });
    }

    /// Writes as another client and reads, so that the view holds it.
    fn prepare(&self, cx: &mut TestAppContext, ops: Value) -> Vec<String> {
        let reply = self
            .rt
            .block_on(self.other.write_scene_ops(&self.project, ops))
            .unwrap();
        self.edit(cx, |v, cx| v.changed(reply.revision, cx));
        self.settle(cx);
        reply.created.into_iter().map(|c| c.node_id).collect()
    }
}

/// Every field of every row, in order; a meta's keys may come in any order.
fn rows(scene: &SceneResponse) -> Vec<Value> {
    scene
        .nodes
        .iter()
        .map(|n| json!([n.id, n.kind, n.parent, n.position, n.title, n.text, n.meta, n.richtext]))
        .collect()
}

#[gpui_kit::test]
fn applied_ink_equals_a_read(cx: &mut TestAppContext) {
    let s = Served::open(cx);
    let page = s.view.read_with(cx, |v, _| v.state.pages[0].id.clone());
    let block = s.prepare(
        cx,
        json!([{"op": "create", "kind": "RichBlock", "parent": page, "text": "note",
            "meta": {"block": "paragraph", "x": 30.0, "y": 40.0, "w": 200.0}}]),
    )[0]
    .clone();
    let mut seed = 454u64;
    let mut next = move |n: u64| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        (seed >> 33) % n
    };
    for step in 0..90 {
        if step == 30 {
            // A second layer, behind which own strokes still go into the first.
            s.prepare(
                cx,
                json!([{"op": "create", "kind": "InkLayer", "parent": page, "meta": {}}]),
            );
        }
        if step == 50 {
            // A new page, with no layer yet.
            s.prepare(
                cx,
                json!([{"op": "create", "kind": "SpatialCanvas", "parent": s.nb, "meta": {}}]),
            );
        }
        if step == 70 {
            // An imported PDF: ink goes into a layer under its page.
            let doc = s.prepare(
                cx,
                json!([
                    {"op": "create", "kind": "PdfDocument", "parent": s.nb, "client_id": "d",
                     "meta": {"asset": "a".repeat(64)}},
                    {"op": "create", "kind": "PdfPage", "parent": "$d",
                     "meta": {"index": 0, "w": 600.0, "h": 800.0}},
                ]),
            );
            assert_eq!(doc.len(), 2);
        }
        let before = s.reads(cx);
        // The first steps after a change of pages draw on the new one.
        let fresh_page = step == 50 || step == 70;
        let kind = if step % 11 == 10 { 8 } else { next(8) };
        s.edit(cx, |v, cx| {
            let last = v.state.pages.len() - 1;
            let ix = next(last as u64 + 1) as usize;
            let on = v.state.pages[if fresh_page { last } else { ix }].clone();
            let ids: Vec<String> = on.strokes.iter().map(|s| s.id.clone()).collect();
            let some: Vec<String> = ids.iter().filter(|_| next(3) == 0).cloned().collect();
            match kind {
                _ if fresh_page => v.gesture = Some(pen(&on.id, &[(-5000.5, 9e6)], true)),
                // A stroke deleted from the middle and a new one, in one batch; a null value.
                8 if ids.len() > 2 => {
                    let layer = on.layers[0].clone();
                    let ops = json!([
                        {"op": "set_meta", "node": ids[0], "key": "color", "value": null},
                        {"op": "delete", "node": ids[ids.len() / 2]},
                        {"op": "create", "kind": "InkStroke", "parent": layer, "client_id": "s",
                         "meta": {"v": 1, "x": 0.0, "y": -0.0, "w": 0.0, "h": 0.0,
                                  "points": [0.0, 0.0, 1.0], "stroke_width": 2.0,
                                  "color": "#333333", "tool": "highlighter"}},
                    ]);
                    v.write_recorded(ops, After::Nothing, cx);
                }
                0 if !some.is_empty() => {
                    some.iter().for_each(|id| {
                        v.eraser.hit(id);
                    });
                    v.gesture = Some(Gesture::Erase {
                        page: on.id.clone(),
                        last: (0.0, 0.0),
                    });
                }
                1 if !some.is_empty() => {
                    v.selection = Some(Selection {
                        page: on.id.clone(),
                        ids: some,
                    });
                    v.gesture = Some(Gesture::MoveSel {
                        page: on.id.clone(),
                        from: (0.0, 0.0),
                        delta: (next(200) as f64 / 3.0 - 30.0, next(100) as f64 / 7.0 + 2.0),
                    });
                }
                2 if !some.is_empty() => {
                    let ops = some
                        .iter()
                        .rev()
                        .map(|id| json!({"op": "set_meta", "node": id, "key": "color", "value": "#ff0000"}))
                        .collect();
                    v.write_recorded(Value::Array(ops), After::Nothing, cx);
                }
                3 => {
                    let meta = json!({"v": 1, "x": 33.33, "y": 41.0, "w": 1.0, "h": 0.1,
                        "points": [0.0, 0.0, 0.5, 1.0, 0.1, 1.0], "stroke_width": 0.7,
                        "color": "#222222", "tool": "pen", "anchor": block, "ax": 3.33, "ay": -1.0});
                    let ops = crate::notebooks_model::stroke_create_ops(&on, meta);
                    v.write_recorded(ops, After::Nothing, cx);
                }
                4 => v.gesture = Some(pen(&on.id, &[(70.1, 70.7)], false)),
                _ => {
                    let points: Vec<(f64, f64)> = (0..2 + next(20))
                        .map(|_| {
                            let big = if next(9) == 0 { 1e5 } else { 1.0 };
                            (
                                (next(20_000) as f64 / 7.0 - 300.0) * big,
                                next(30_000) as f64 / 11.0 - 200.0,
                            )
                        })
                        .collect();
                    v.gesture = Some(pen(&on.id, &points, next(4) == 0));
                }
            }
            v.pointer_up(Point::default(), cx);
        });
        s.settle(cx);
        assert_eq!(s.reads(cx), before, "step {step} kind {kind} read");
        s.assert_holds_what_the_server_has(cx, &format!("step {step} kind {kind}"));
    }
    s.view.read_with(cx, |v, _| {
        let pdf = v.state.pages.iter().find(|p| p.pdf.is_some()).unwrap();
        assert!(!pdf.layers.is_empty(), "no ink went onto the PDF page");
    });
}

#[gpui_kit::test]
fn a_write_answered_while_reading_is_read_back(cx: &mut TestAppContext) {
    let s = Served::open(cx);
    let at = s.seen(cx);
    s.edit(cx, |v, cx| {
        let page = v.state.pages[0].id.clone();
        let ops = json!([{"op": "create", "kind": "InkLayer", "parent": page, "client_id": "l"}]);
        let made = [CreatedNode {
            client_id: Some("l".into()),
            node_id: "9999@1".into(),
        }];
        let revs = Some((at, at + 1));
        let under_way = |cx: &mut Context<NotebooksView>| Some(cx.spawn(async |_, _| {}));
        v.pages_task = under_way(cx);
        assert!(!v.apply_own(&ops, &made, revs, cx), "page read under way");
        v.pages_task = None;
        v.list_task = under_way(cx);
        assert!(!v.apply_own(&ops, &made, revs, cx), "list read under way");
        v.list_task = None;
        assert!(
            !v.apply_own(&ops, &made, Some((at + 1, at + 2)), cx),
            "another write"
        );
        assert!(!v.apply_own(&ops, &made, None, cx), "no numbers");
        assert!(v.apply_own(&ops, &made, revs, cx));
    });
}

#[gpui_kit::test]
fn a_change_after_the_own_write_is_read(cx: &mut TestAppContext) {
    let s = Served::open(cx);
    let at = s.seen(cx);
    let before = s.reads(cx);
    // Announced while the own write is under way, and newer than it: someone else's.
    s.edit(cx, |v, cx| {
        draw(v, 40.0, cx);
        v.changed(Some(at + 2), cx);
    });
    s.settle(cx);
    assert_eq!(s.reads(cx), (before.0 + 1, before.1 + 1));
    assert_eq!(s.ids(cx), s.saved());
}

fn pen(page: &str, points: &[(f64, f64)], highlighter: bool) -> Gesture {
    Gesture::Draw {
        page: page.to_owned(),
        samples: points
            .iter()
            .map(|&(x, y)| Sample { x, y, p: 0.37 })
            .collect(),
        highlighter,
        color: "#111111".to_owned(),
        width: 2.3,
    }
}

/// Cost of one own stroke, pen-up until idle, read back (as before #454) against applied.
/// `cargo test --release -p cboard-desktop-gpui own_stroke_cost -- --ignored --nocapture`
#[gpui_kit::test]
#[ignore = "a measurement"]
fn own_stroke_cost(cx: &mut TestAppContext) {
    let s = Served::open(cx);
    let page = s.view.read_with(cx, |v, _| v.state.pages[0].id.clone());
    let layer = s.prepare(
        cx,
        json!([{"op": "create", "kind": "InkLayer", "parent": page, "meta": {}}]),
    )[0]
    .clone();
    let points: Vec<f64> = (0..80)
        .flat_map(|i| [f64::from(i) * 2.25, f64::from(i % 7) * 1.25, 0.5])
        .collect();
    let mut have = 0;
    for strokes in [1500, 3000] {
        while have < strokes {
            let ops: Vec<Value> = (0..100)
                .map(|i| {
                    let n = have + i;
                    json!({"op": "create", "kind": "InkStroke", "parent": layer, "meta":
                        {"v": 1, "x": f64::from(n % 4) * 190.0, "y": f64::from(n / 4) * 2.5,
                         "w": 178.0, "h": 8.0, "points": points, "stroke_width": 2.0,
                         "color": "#111111", "tool": "pen"}})
                })
                .collect();
            s.prepare(cx, Value::Array(ops));
            have += 100;
        }
        let path = format!("/v1/projects/{}/scene?root={}", s.project, s.nb);
        let read: Value = s.rt.block_on(s.other.send_get(&path)).unwrap();
        println!(
            "{strokes} strokes: one page read is {} bytes",
            read.to_string().len()
        );
        for pair in 0..6 {
            for applied in [pair % 2 == 1, pair % 2 == 0] {
                let before = s.reads(cx);
                let start = std::time::Instant::now();
                s.edit(cx, |v, cx| {
                    if !applied {
                        v.seen.pages = None;
                    }
                    draw(v, 500.0, cx);
                });
                let mut ui = start.elapsed();
                let idle = |cx: &mut TestAppContext, ui: &mut Duration| loop {
                    let t = std::time::Instant::now();
                    cx.run_until_parked();
                    let done = s.view.read_with(cx, |v, _| {
                        v.writes_in_flight == 0 && v.list_task.is_none() && v.pages_task.is_none()
                    });
                    *ui += t.elapsed();
                    if done {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(1));
                };
                idle(cx, &mut ui);
                // The server's `changed` for the write: it used to read once more.
                let t = std::time::Instant::now();
                let at = s.seen(cx);
                s.edit(cx, |v, cx| match applied {
                    true => v.changed(Some(at), cx),
                    false => v.refresh(cx),
                });
                ui += t.elapsed();
                idle(cx, &mut ui);
                let total = start.elapsed();
                let after = s.reads(cx);
                println!(
                    "{strokes} pair {pair} {}: list reads {}, page reads {}, ui {:.1} ms, total {:.1} ms",
                    if applied { "after " } else { "before" },
                    after.0 - before.0,
                    after.1 - before.1,
                    ui.as_secs_f64() * 1e3,
                    total.as_secs_f64() * 1e3,
                );
            }
        }
    }
}

#[gpui_kit::test]
fn a_notebook_made_elsewhere_between_the_reads_reaches_the_list(cx: &mut TestAppContext) {
    let s = Served::open(cx);
    // Made after the list read and before a page read, and not announced yet.
    let reply = s.rt.block_on(
        s.other
            .write_scene_ops(&s.project, create_notebook_ops("B")),
    );
    let b = reply.unwrap().created[0].node_id.clone();
    s.edit(cx, |v, cx| v.fetch_pages(cx));
    s.settle(cx);
    s.draw(cx, 40.0);
    s.settle(cx);
    // Its `changed` came merged with the own stroke's.
    let now = s.seen(cx);
    s.edit(cx, |v, cx| v.changed(Some(now), cx));
    s.settle(cx);
    assert!(
        s.view
            .read_with(cx, |v, _| v.state.list.iter().any(|n| n.id == b)),
        "the other notebook is missing"
    );
}

#[gpui_kit::test]
fn a_list_read_begun_before_a_reconnect_is_dropped(cx: &mut TestAppContext) {
    let s = Served::open(cx);
    let before = s.reads(cx);
    s.edit(cx, |v, cx| {
        v.refresh(cx);
        v.reconnected(cx);
        assert!(
            v.list_gen > before.0 + 1 && !v.refresh_again,
            "still waits for the older read"
        );
    });
    s.settle(cx);
}

#[gpui_kit::test]
fn a_change_heard_of_during_a_failed_read_is_still_read(cx: &mut TestAppContext) {
    let s = Served::open(cx);
    let page = s.view.read_with(cx, |v, _| v.state.pages[0].id.clone());
    let at = s.seen(cx);
    // What the server committed: an own write, another client's, a second own write.
    let ops = json!([
        {"op": "create", "kind": "InkLayer", "parent": page, "client_id": "l"},
        {"op": "create", "kind": "InkStroke", "parent": "$l", "client_id": "s", "meta":
            {"v": 1, "x": 1.0, "y": 1.0, "w": 0.0, "h": 0.0, "points": [0.0, 0.0, 0.5],
             "stroke_width": 2.0, "color": "#111111", "tool": "pen"}},
    ]);
    let write = s.other.write_scene_ops(&s.project, ops.clone());
    let first = s.rt.block_on(write).unwrap();
    s.other_writes(cx);
    let last = s.other_writes(cx);
    s.edit(cx, |v, cx| {
        v.writes_in_flight = 2;
        v.changed(Some(last), cx);
        // The second own write is answered first, and a read begun after it fails.
        let revs = Some((last - 1, last));
        v.write_answered(&After::Nothing, None, &json!([]), revs, Ok(Vec::new()), cx);
        v.refresh(cx);
        assert!(v.list_task.take().is_some(), "no read to fail");
        let made = crate::scene::created_nodes_from_reply(&first);
        let revs = Some((at, at + 1));
        v.write_answered(&After::Nothing, None, &ops, revs, Ok(made), cx);
    });
    s.settle(cx);
    assert_eq!(s.ids(cx), s.saved(), "the other client's stroke is missing");
}

/// One stroke's ops, as the view sends them.
fn stroke_ops(page: &str, y: f64) -> Value {
    json!([
        {"op": "create", "kind": "InkLayer", "parent": page, "client_id": "l"},
        {"op": "create", "kind": "InkStroke", "parent": "$l", "client_id": "s", "meta":
            {"v": 1, "x": 1.0, "y": y, "w": 0.0, "h": 0.0, "points": [0.0, 0.0, 0.5],
             "stroke_width": 2.0, "color": "#111111", "tool": "pen"}},
    ])
}

/// Own writes the server took one after the other, answered in the given order. Another client
/// writes just before own write number `other`.
fn answered_in(s: &Served, cx: &mut TestAppContext, order: &[usize], other: Option<usize>) {
    let page = s.view.read_with(cx, |v, _| v.state.pages[0].id.clone());
    let sent: Vec<_> = (0..order.len())
        .map(|i| {
            if other == Some(i) {
                s.other_writes(cx);
            }
            let ops = stroke_ops(&page, 10.0 * i as f64);
            let write = s.other.write_scene_ops(&s.project, ops.clone());
            (ops, s.rt.block_on(write).unwrap())
        })
        .collect();
    s.edit(cx, |v, cx| {
        v.writes_in_flight = order.len();
        for &i in order {
            let (ops, reply) = &sent[i];
            let made = crate::scene::created_nodes_from_reply(reply);
            let revs = reply.previous_revision.zip(reply.revision);
            v.write_answered(&After::Nothing, None, ops, revs, Ok(made), cx);
        }
    });
}

#[gpui_kit::test]
fn answers_that_overtake_each_other_are_not_read(cx: &mut TestAppContext) {
    let s = Served::open(cx);
    for order in [[1, 0, 2], [2, 1, 0], [1, 2, 0], [2, 0, 1], [0, 2, 1]] {
        let before = s.reads(cx);
        answered_in(&s, cx, &order, None);
        s.settle(cx);
        assert_eq!(s.reads(cx), before, "{order:?} was read");
        s.assert_holds_what_the_server_has(cx, &format!("{order:?}"));
    }
}

#[gpui_kit::test]
fn another_writers_change_between_overtaking_answers_is_read(cx: &mut TestAppContext) {
    let s = Served::open(cx);
    for order in [[1, 0, 2], [2, 1, 0], [1, 2, 0], [2, 0, 1], [0, 2, 1]] {
        for other in 0..3 {
            let before = s.reads(cx);
            answered_in(&s, cx, &order, Some(other));
            s.settle(cx);
            let step = format!("{order:?}, another before {other}");
            assert!(s.reads(cx).1 > before.1, "{step}: not read");
            s.assert_holds_what_the_server_has(cx, &step);
        }
    }
}

#[gpui_kit::test]
fn an_early_answer_is_read_when_the_earlier_write_fails(cx: &mut TestAppContext) {
    let s = Served::open(cx);
    let page = s.view.read_with(cx, |v, _| v.state.pages[0].id.clone());
    let ops = stroke_ops(&page, 10.0);
    // The first write is stored, but its answer is lost.
    s.other_writes(cx);
    let write = s.other.write_scene_ops(&s.project, ops.clone());
    let reply = s.rt.block_on(write).unwrap();
    s.edit(cx, |v, cx| {
        v.writes_in_flight = 2;
        let made = crate::scene::created_nodes_from_reply(&reply);
        let revs = reply.previous_revision.zip(reply.revision);
        v.write_answered(&After::Nothing, None, &ops, revs, Ok(made), cx);
        assert!(v.list_task.is_none(), "did not wait");
        let lost = Err("no answer".to_owned());
        v.write_answered(&After::Nothing, None, &json!([]), None, lost, cx);
    });
    s.settle(cx);
    s.assert_holds_what_the_server_has(cx, "after a lost answer");
}
