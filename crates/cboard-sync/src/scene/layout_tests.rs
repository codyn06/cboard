use crate::scene::{apply_ops, project};
use crate::scene_store::{Origin, SceneStore};
use cboard_core::scene::SceneOp;
use cboard_storage::Db;
use loro::LoroDoc;
use serde_json::{json, Value};
use std::sync::Arc;

fn ops(v: Value) -> Vec<SceneOp> {
    serde_json::from_value(v).unwrap()
}

/// `[x, y, w, h]` of every node, by id.
fn boxes(doc: &LoroDoc) -> Vec<(String, [Option<f64>; 4])> {
    let mut out: Vec<_> = project(doc)
        .0
        .into_iter()
        .map(|r| {
            let at = ["x", "y", "w", "h"].map(|k| r.meta.get(k).and_then(Value::as_f64));
            (r.node_id, at)
        })
        .collect();
    out.sort_by(|p, q| p.0.cmp(&q.0));
    out
}

fn box_of(doc: &LoroDoc, id: &str) -> [Option<f64>; 4] {
    boxes(doc).into_iter().find(|b| b.0 == id).unwrap().1
}

fn b(x: f64, y: f64, w: f64, h: f64) -> [Option<f64>; 4] {
    [x, y, w, h].map(Some)
}

/// A page with a row (gap 10) of two 20×20 rectangles; returns their ids after `[page, row]`.
fn row() -> Value {
    json!([
        {"op":"create","kind":"SpatialCanvas","client_id":"p"},
        {"op":"create","kind":"Frame","parent":"$p","client_id":"f",
         "meta":{"x":0,"y":0,"w":200,"h":100,"layout":"row","layout_gap":10}},
        {"op":"create","kind":"VectorPath","parent":"$f","client_id":"a",
         "meta":{"x":50,"y":50,"w":20,"h":20}},
        {"op":"create","kind":"VectorPath","parent":"$f","client_id":"b",
         "meta":{"x":90,"y":90,"w":20,"h":20}},
    ])
}

#[test]
fn a_write_lays_its_stacks_out_in_the_same_change() {
    let doc = LoroDoc::new();
    crate::scene::prepare_doc(&doc);
    let made: Vec<String> = apply_ops(&doc, &ops(row()))
        .unwrap()
        .into_iter()
        .map(|c| c.node_id)
        .collect();
    let [_, f, a, bb] = made.try_into().unwrap();
    assert_eq!(box_of(&doc, &a), b(0.0, 0.0, 20.0, 20.0));
    assert_eq!(box_of(&doc, &bb), b(30.0, 0.0, 20.0, 20.0));

    // A move, a setting, a flag and a delete, each on its own.
    let run = |v: Value| apply_ops(&doc, &ops(v)).unwrap();
    run(json!([{"op":"move","node":a,"parent":f,"index":1}]));
    assert_eq!(box_of(&doc, &a), b(30.0, 0.0, 20.0, 20.0));
    run(json!([{"op":"set_meta","node":f,"key":"layout_gap","value":0}]));
    assert_eq!(box_of(&doc, &a), b(20.0, 0.0, 20.0, 20.0));
    run(json!([{"op":"set_meta","node":bb,"key":"hidden","value":true}]));
    assert_eq!(box_of(&doc, &a), b(0.0, 0.0, 20.0, 20.0));
    run(json!([{"op":"set_meta","node":bb,"key":"hidden","value":null}]));
    run(json!([{"op":"delete","node":bb}]));
    assert_eq!(box_of(&doc, &a), b(0.0, 0.0, 20.0, 20.0));
    // Leaving the stack: the one left behind closes up, the one that left keeps its place.
    let c = run(
        json!([{"op":"create","kind":"VectorPath","parent":f,"index":0,"client_id":"c",
        "meta":{"w":5,"h":5}}]),
    );
    assert_eq!(box_of(&doc, &a), b(5.0, 0.0, 20.0, 20.0));
    let page = project(&doc).0[0].node_id.clone();
    run(json!([{"op":"move","node":c[0].node_id,"parent":page}]));
    assert_eq!(box_of(&doc, &a), b(0.0, 0.0, 20.0, 20.0));
    assert_eq!(box_of(&doc, &c[0].node_id), b(0.0, 0.0, 5.0, 5.0));
}

#[tokio::test]
async fn conflicting_edits_end_in_one_layout_with_nothing_left_to_write() {
    for flipped in [false, true] {
        let tmp = cboard_testdir::tempdir().unwrap();
        let mut sides = Vec::new();
        for name in ["a.db", "b.db"] {
            let db = Db::open(tmp.path().join(name)).unwrap();
            crate::scene_store::migrate_all(&db).unwrap();
            let user = "00000000-0000-7000-8000-000000000001";
            let now = cboard_core::seams::Clock::now(&cboard_core::seams::SystemClock);
            db.write(|c| cboard_storage::users::create(c, now, user, None, Some("You")))
                .unwrap();
            let project = cboard_storage::projects::create(
                &db,
                &cboard_core::seams::SystemIdGen,
                now,
                user,
                "P",
                "private",
            )
            .unwrap()["id"]
                .as_str()
                .unwrap()
                .to_owned();
            sides.push((SceneStore::new(Arc::new(db)), project));
        }
        let (a, b_) = (&sides[0], &sides[1]);
        let made =
            a.0.write_ops(&a.1, &ops(row()), Origin::Local)
                .await
                .unwrap();
        b_.0.import_remote(&b_.1, &made.update).await.unwrap();
        let ids: Vec<&str> = made.created.iter().map(|c| c.node_id.as_str()).collect();
        let (f, first) = (ids[1], ids[2]);

        let from_a =
            a.0.write_ops(
                &a.1,
                &ops(json!([
                    {"op":"set_meta","node":f,"key":"layout_gap","value":30},
                    {"op":"create","kind":"VectorPath","parent":f,"meta":{"w":8,"h":8}},
                ])),
                Origin::Local,
            )
            .await
            .unwrap();
        let from_b =
            b_.0.write_ops(
                &b_.1,
                &ops(json!([{"op":"set_meta","node":first,"key":"w","value":70}])),
                Origin::Local,
            )
            .await
            .unwrap();

        async fn vv(side: &(SceneStore, String)) -> loro::VersionVector {
            side.0.read(&side.1, |d| d.oplog_vv()).await.unwrap()
        }
        async fn since(side: &(SceneStore, String), v: loro::VersionVector) -> Vec<u8> {
            side.0
                .read(&side.1, |d| {
                    d.export(loro::ExportMode::updates(&v)).unwrap()
                })
                .await
                .unwrap()
        }
        if flipped {
            a.0.import_remote(&a.1, &from_b.update).await.unwrap();
            b_.0.import_remote(&b_.1, &from_a.update).await.unwrap();
        } else {
            b_.0.import_remote(&b_.1, &from_a.update).await.unwrap();
            a.0.import_remote(&a.1, &from_b.update).await.unwrap();
        }
        // What each laid out after the merge goes across once more.
        let for_b = since(a, vv(b_).await).await;
        let for_a = since(b_, vv(a).await).await;
        b_.0.import_remote(&b_.1, &for_b).await.unwrap();
        a.0.import_remote(&a.1, &for_a).await.unwrap();

        assert_eq!(
            vv(a).await,
            vv(b_).await,
            "nobody answered the last exchange"
        );
        let left = a.0.read(&a.1, boxes).await.unwrap();
        assert_eq!(left, b_.0.read(&b_.1, boxes).await.unwrap());
        let mut xs: Vec<_> = left
            .iter()
            .filter(|(id, _)| id != ids[0] && id != f)
            .map(|(_, at)| (at[0].unwrap(), at[2].unwrap()))
            .collect();
        xs.sort_by(|p, q| p.0.total_cmp(&q.0));
        // 70 wide, gap 30, 20 wide, gap 30, 8 wide, in whatever order the merge put the new one.
        assert_eq!(xs.len(), 3);
        for pair in xs.windows(2) {
            assert_eq!(pair[1].0, pair[0].0 + pair[0].1 + 30.0, "{xs:?}");
        }
    }
}

#[test]
fn an_update_of_derived_values_alone_is_not_answered() {
    // Another version of the app might compute different numbers: that must not start a loop.
    let doc = LoroDoc::new();
    crate::scene::prepare_doc(&doc);
    let made = apply_ops(&doc, &ops(row())).unwrap();
    let tree = doc.get_tree(crate::scene::SCENE_TREE);
    doc.commit();
    let before = doc.state_frontiers();
    let id = loro::TreeID::try_from(made[2].node_id.as_str()).unwrap();
    tree.get_meta(id).unwrap().insert("x", 3).unwrap();
    super::settle(&doc, &before).unwrap();
    assert_eq!(box_of(&doc, &made[2].node_id)[0], Some(3.0));
}

/// A page with a main button that fits its label, and a row (gap 10) of a copy of it and a
/// 20 x 20 rectangle; ids of `[page, main, label, row, copy, rectangle]`.
fn copy_in_a_row(doc: &LoroDoc) -> [String; 6] {
    crate::scene::prepare_doc(doc);
    let made: Vec<String> = apply_ops(
        doc,
        &ops(json!([
            {"op":"create","kind":"SpatialCanvas","client_id":"p"},
            {"op":"create","kind":"ComponentMaster","parent":"$p","client_id":"m",
             "meta":{"title":"B","x":0,"y":300,"layout":"row","layout_padding":10,
                "layout_w":"fit","layout_h":"fit"}},
            {"op":"create","kind":"TextNode","parent":"$m","text":"mm","client_id":"t",
             "meta":{"layout_w":"fit","layout_h":"fit"}},
            {"op":"create","kind":"Frame","parent":"$p","client_id":"f",
             "meta":{"x":0,"y":0,"w":400,"h":100,"layout":"row","layout_gap":10}},
            {"op":"create","kind":"ComponentInstance","parent":"$f","meta":{"component":"$m"}},
            {"op":"create","kind":"VectorPath","parent":"$f","meta":{"w":20,"h":20}},
        ])),
    )
    .unwrap()
    .into_iter()
    .map(|c| c.node_id)
    .collect();
    made.try_into().unwrap()
}

#[test]
fn a_stack_holding_a_copy_follows_its_main_its_overrides_and_text_styles() {
    let doc = LoroDoc::new();
    let [_, main, label, _, copy, rect] = copy_in_a_row(&doc);
    let run = |v: Value| apply_ops(&doc, &ops(v)).unwrap();
    // Two "m" at 16 px are 28 wide, with padding 48.
    assert_eq!(box_of(&doc, &main), b(0.0, 300.0, 48.0, 40.0));
    assert_eq!(box_of(&doc, &rect)[0], Some(58.0));
    assert_eq!(box_of(&doc, &copy), [Some(0.0), Some(0.0), None, None]);

    run(json!([{"op":"edit_text","node":label,"pos":0,"insert":"mm"}]));
    assert_eq!(box_of(&doc, &rect)[0], Some(86.0), "the main grew");
    run(json!([{"op":"set_meta","node":copy,"key":format!("override:{label}:text"),"value":"m"}]));
    assert_eq!(box_of(&doc, &rect)[0], Some(44.0), "only this copy's text");

    run(json!([
        {"op":"set_style","name":"Body","value":{"font_size":16}},
        {"op":"apply_style","node":label,"slot":"text","name":"Body"},
    ]));
    run(json!([{"op":"set_style","name":"Body","value":{"font_size":32}}]));
    assert_eq!(box_of(&doc, &rect)[0], Some(58.0), "a larger style");
}

/// Sends `doc` what `from` has and it lacks, as a remote update; true when it answered.
fn deliver(doc: &LoroDoc, from: &LoroDoc) -> bool {
    let update = from
        .export(loro::ExportMode::updates(&doc.oplog_vv()))
        .unwrap();
    let before = doc.state_frontiers();
    doc.import(&update).unwrap();
    let merged = doc.oplog_vv();
    super::settle(doc, &before).unwrap();
    doc.commit();
    doc.oplog_vv() != merged
}

#[test]
fn components_put_into_each_other_at_once_stop_growing_and_stop_answering() {
    let a = LoroDoc::new();
    crate::scene::prepare_doc(&a);
    let hug = json!({"layout":"row","layout_padding":10,"layout_w":"fit","layout_h":"fit"});
    let made = apply_ops(
        &a,
        &ops(json!([
            {"op":"create","kind":"SpatialCanvas","client_id":"p"},
            {"op":"create","kind":"ComponentMaster","parent":"$p","meta":hug},
            {"op":"create","kind":"ComponentMaster","parent":"$p","meta":hug},
        ])),
    )
    .unwrap();
    let (m, n) = (made[1].node_id.clone(), made[2].node_id.clone());
    let b = a.fork();
    let put = |doc: &LoroDoc, into: &str, of: &str| {
        apply_ops(
            doc,
            &ops(
                json!([{"op":"create","kind":"ComponentInstance","parent":into,
                "meta":{"component":of}}]),
            ),
        )
        .unwrap();
    };
    put(&a, &m, &n);
    put(&b, &n, &m);
    let mut rounds = 0;
    while deliver(&a, &b) | deliver(&b, &a) {
        rounds += 1;
        assert!(rounds < 4, "they go on answering each other");
    }
    assert_eq!(boxes(&a), boxes(&b));
    assert!(box_of(&a, &m)[2].unwrap() < 400.0);
}

#[test]
fn filling_copies_in_groups_of_each_others_mains_stop_answering() {
    let a = LoroDoc::new();
    crate::scene::prepare_doc(&a);
    let hug = json!({"layout":"row","layout_padding":10,"layout_w":"fit","layout_h":"fit"});
    let made = apply_ops(
        &a,
        &ops(json!([
            {"op":"create","kind":"SpatialCanvas","client_id":"p"},
            {"op":"create","kind":"ComponentMaster","parent":"$p","client_id":"m","meta":hug},
            {"op":"create","kind":"ComponentMaster","parent":"$p","client_id":"n","meta":hug},
            {"op":"create","kind":"Group","parent":"$m"},
            {"op":"create","kind":"Group","parent":"$n"},
        ])),
    )
    .unwrap();
    let ids: Vec<String> = made.into_iter().map(|c| c.node_id).collect();
    let b = a.fork();
    for (doc, into, of) in [(&a, &ids[3], &ids[2]), (&b, &ids[4], &ids[1])] {
        let copy = json!([{"op":"create","kind":"ComponentInstance","parent":into,
            "meta":{"component":of,"x":0,"y":0,"layout_w":"fill"}}]);
        apply_ops(doc, &ops(copy)).unwrap();
    }
    let mut rounds = 0;
    while deliver(&a, &b) | deliver(&b, &a) {
        rounds += 1;
        assert!(rounds < 4, "they go on answering each other");
    }
    assert_eq!(boxes(&a), boxes(&b));
}

#[test]
fn a_main_inside_another_main_counts_in_the_size_of_its_copies() {
    let doc = LoroDoc::new();
    crate::scene::prepare_doc(&doc);
    let hug = json!({"x":0,"y":0,"layout":"row","layout_padding":10,
        "layout_w":"fit","layout_h":"fit"});
    let made = apply_ops(
        &doc,
        &ops(json!([
            {"op":"create","kind":"SpatialCanvas","client_id":"p"},
            {"op":"create","kind":"ComponentMaster","parent":"$p","client_id":"a","meta":hug},
            {"op":"create","kind":"Frame","parent":"$a","client_id":"f","meta":hug},
            {"op":"create","kind":"ComponentMaster","parent":"$f","client_id":"b",
             "meta":{"w":120,"h":30}},
            {"op":"create","kind":"VectorPath","parent":"$f","meta":{"w":30,"h":30}},
            {"op":"create","kind":"Frame","parent":"$p","client_id":"s",
             "meta":{"x":0,"y":0,"w":900,"h":100,"layout":"row"}},
            {"op":"create","kind":"ComponentInstance","parent":"$s","meta":{"component":"$a"}},
            {"op":"create","kind":"VectorPath","parent":"$s","meta":{"w":20,"h":20}},
            {"op":"create","kind":"ComponentInstance","parent":"$s","meta":{"component":"$b"}},
        ])),
    )
    .unwrap();
    assert_eq!(box_of(&doc, &made[1].node_id)[2], Some(190.0));
    assert_eq!(box_of(&doc, &made[7].node_id)[0], Some(190.0));
}

#[test]
fn a_text_style_changed_while_a_layer_was_linked_to_it_sizes_the_layer() {
    let a = LoroDoc::new();
    let [_, _, label, _, _, rect] = copy_in_a_row(&a);
    let run = |doc: &LoroDoc, v: Value| {
        apply_ops(doc, &ops(v)).unwrap();
    };
    run(
        &a,
        json!([{"op":"set_style","name":"Body","value":{"font_size":16}}]),
    );
    let b = a.fork();
    run(
        &a,
        json!([{"op":"set_style","name":"Body","value":{"font_size":32}}]),
    );
    run(
        &b,
        json!([{"op":"apply_style","node":label,"slot":"text","name":"Body"}]),
    );
    let small = box_of(&b, &rect)[0].unwrap();
    while deliver(&a, &b) | deliver(&b, &a) {}
    assert_eq!(boxes(&a), boxes(&b));
    assert!(
        box_of(&a, &rect)[0].unwrap() > small,
        "drawn larger, so laid out larger"
    );
}
