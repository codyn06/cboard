//! The per-project scene hub works without any relay or room loop: validated publish and
//! subscribe, sender ids, and lag dropping frames.

use cboard_core::presence::{AssetNotify, CursorState, Ephemeral, ViewState};
use cboard_storage::Db;
use cboard_sync::{
    client::{TAG_ASSET_NOTIFY, TAG_EPHEMERAL, TAG_UPDATE},
    hub::{HUB_CAPACITY, MAX_EPHEMERAL_BYTES},
    scene_store::{migrate_all, SceneStore},
    SyncManager,
};
use std::sync::Arc;
use tokio::sync::broadcast::error::{RecvError, TryRecvError};

fn cursor(x: f32) -> Vec<u8> {
    let mut f = vec![TAG_EPHEMERAL];
    f.extend(
        Ephemeral::Cursor(CursorState {
            peer: 1,
            x,
            y: 0.0,
            node_id: None,
        })
        .encode()
        .unwrap(),
    );
    f
}

fn manager(tmp: &cboard_testdir::TempDir) -> SyncManager {
    let db = Arc::new(Db::open(tmp.path().join("cboard.db")).unwrap());
    migrate_all(&db).unwrap();
    let scene = Arc::new(SceneStore::new(Arc::clone(&db)));
    SyncManager::new(db, "u1".into(), None).with_scene(scene)
}

#[test]
fn hub_cap_matches_the_relay() {
    assert_eq!(MAX_EPHEMERAL_BYTES, cboard_relay::MAX_EPHEMERAL_BYTES);
}

#[tokio::test]
async fn hub_publish_and_subscribe_work_without_a_relay() {
    let tmp = cboard_testdir::TempDir::new().unwrap();
    let mgr = manager(&tmp);
    let hub = mgr.scene_hub("P1");
    assert!(
        Arc::ptr_eq(&hub, &mgr.scene_hub("p1")),
        "one hub per project, ids are case-insensitive"
    );
    assert!(!Arc::ptr_eq(&hub, &mgr.scene_hub("p2")));

    let (me, other) = (hub.participant_id(), hub.participant_id());
    assert_ne!(me, other);
    let mut rx = hub.subscribe();
    let frame = cursor(4.0);
    assert!(hub.publish(me, &frame));
    let got = rx.recv().await.unwrap();
    assert_eq!(got.from, me);
    assert_eq!(&*got.bytes, frame.as_slice());

    let mut notify = vec![TAG_ASSET_NOTIFY];
    notify.extend(
        AssetNotify {
            asset_hash: [7; 32],
            size: 3,
            mime: "image/png".into(),
        }
        .encode()
        .unwrap(),
    );
    assert!(hub.publish(other, &notify));
    assert_eq!(rx.recv().await.unwrap().from, other);

    // Malformed, foreign-tag and oversized frames are dropped.
    let mut oversized = cursor(1.0);
    oversized.resize(MAX_EPHEMERAL_BYTES + 2, 0);
    for bad in [
        vec![],
        vec![TAG_EPHEMERAL],
        vec![TAG_EPHEMERAL, 1, 3, 0xff],
        vec![TAG_ASSET_NOTIFY, 1, 2, 3],
        vec![TAG_UPDATE, 1, 2, 3],
        vec![0x7f, 1],
        oversized,
    ] {
        assert!(
            !hub.publish(me, &bad),
            "accepted {:?}",
            &bad[..bad.len().min(8)]
        );
    }
    assert!(matches!(rx.try_recv(), Err(TryRecvError::Empty)));
}

#[tokio::test]
async fn a_lagging_receiver_loses_frames() {
    let tmp = cboard_testdir::TempDir::new().unwrap();
    let mgr = manager(&tmp);
    let hub = mgr.scene_hub("p");
    let me = hub.participant_id();
    let mut rx = hub.subscribe();
    for i in 0..HUB_CAPACITY + 10 {
        assert!(hub.publish(me, &cursor(i as f32)));
    }
    assert!(matches!(rx.recv().await, Err(RecvError::Lagged(10))));
    // It continues with the oldest frame still buffered.
    assert_eq!(&*rx.recv().await.unwrap().bytes, cursor(10.0).as_slice());
}

/// Apps without the view kind reject it here exactly as they reject any other unknown kind.
#[tokio::test]
async fn the_hub_passes_a_view_frame_and_drops_a_kind_it_does_not_know() {
    let tmp = cboard_testdir::TempDir::new().unwrap();
    let hub = manager(&tmp).scene_hub("p1");
    let mut rx = hub.subscribe();
    let mut view = vec![TAG_EPHEMERAL];
    view.extend(
        Ephemeral::View(ViewState {
            peer: 1,
            page_id: "page-1".into(),
            x: 1.0,
            y: 2.0,
            zoom: 1.0,
            following: 0,
        })
        .encode()
        .unwrap(),
    );
    assert!(hub.publish(1, &view));
    assert_eq!(&*rx.recv().await.unwrap().bytes, view.as_slice());

    let mut unknown = view.clone();
    unknown[2] = 99;
    assert!(!hub.publish(1, &unknown));
    assert!(matches!(rx.try_recv(), Err(TryRecvError::Empty)));
}
