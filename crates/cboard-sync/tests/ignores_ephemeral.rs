//! Ephemeral and asset-notify frames travel between two peers' scene hubs through a real
//! in-process relay, malformed ones are dropped, and none of it is persisted anywhere: not in
//! the scene oplog, not in `scene_nodes`, not in the relay's `room_updates`.

mod common;

use cboard_core::presence::{CursorState, Ephemeral};
use cboard_sync::{
    client::{ws_room_url, InviteUri, TAG_ASSET_NOTIFY, TAG_EPHEMERAL},
    hub::HubFrame,
    scene_store::Origin,
};
use common::{ops, peer, start_relay, wait_until, Peer};
use futures_util::SinkExt;
use std::time::Duration;
use tokio::sync::broadcast;
use tokio_tungstenite::{
    connect_async,
    tungstenite::{client::IntoClientRequest, http::HeaderValue, Message},
};

fn cursor_frame(peer: u64, x: f32) -> Vec<u8> {
    let mut f = vec![TAG_EPHEMERAL];
    f.extend(
        Ephemeral::Cursor(CursorState {
            peer,
            x,
            y: -x,
            node_id: Some("n-1".into()),
        })
        .encode()
        .unwrap(),
    );
    f
}

/// Publishes `frame` on `from`'s hub until it arrives on `rx` (the room loops may still be
/// connecting). Returns every frame `rx` saw.
async fn deliver(
    from: &Peer,
    pid: &str,
    frame: &[u8],
    rx: &mut broadcast::Receiver<HubFrame>,
) -> Vec<Vec<u8>> {
    let hub = from.mgr.scene_hub(pid);
    let me = hub.participant_id();
    let mut seen = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        assert!(hub.publish(me, frame));
        let wait = tokio::time::Instant::now() + Duration::from_millis(200);
        while let Ok(Ok(f)) = tokio::time::timeout_at(wait, rx.recv()).await {
            seen.push(f.bytes.to_vec());
            if *f.bytes == *frame {
                return seen;
            }
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "ephemeral frame never arrived"
        );
    }
}

#[tokio::test]
async fn ephemeral_frames_are_forwarded_between_hubs_and_never_persisted() {
    let tmp = tempfile::TempDir::new().unwrap();
    let relay = start_relay(tmp.path()).await;
    let a = peer(&tmp.path().join("a.db"));
    let b = peer(&tmp.path().join("b.db"));
    let pid = a.new_project("Ephemeral");
    a.scene
        .write_ops(
            &pid,
            &ops(r#"[{"op":"create","kind":"NotebookDoc","meta":{"title":"Doc"}}]"#),
            Origin::Local,
        )
        .await
        .unwrap();
    let invite = a.mgr.share(&pid, &relay.url, None).await.unwrap();
    b.mgr.join(&invite.format()).await.unwrap();
    // A second write so both peers have an oplog row to watch.
    a.scene
        .write_ops(
            &pid,
            &ops(r#"[{"op":"create","kind":"NotebookDoc","meta":{"title":"Doc 2"}}]"#),
            Origin::Local,
        )
        .await
        .unwrap();
    a.mgr.notify_local_change(&pid);
    wait_until("B has both docs", || async {
        b.rows(&pid).await.len() == 2
    })
    .await;

    let counts = || {
        (
            a.count("project_crdt_oplog", &pid),
            a.count("scene_nodes", &pid),
            b.count("project_crdt_oplog", &pid),
            b.count("scene_nodes", &pid),
            relay.room_updates(),
        )
    };
    let before = counts();
    let mut rx_a = a.mgr.scene_hub(&pid).subscribe();
    let mut rx_b = b.mgr.scene_hub(&pid).subscribe();

    // A rogue room member sends malformed presence straight to the relay.
    let inv = InviteUri::parse(&invite.format()).unwrap();
    let mut req = ws_room_url(&inv.relay_url, &inv.room_id)
        .unwrap()
        .into_client_request()
        .unwrap();
    req.headers_mut().insert(
        "Authorization",
        HeaderValue::from_str(&format!("Bearer {}", inv.share_token)).unwrap(),
    );
    let (mut rogue, _) = connect_async(req).await.unwrap();
    for bad in [
        vec![TAG_EPHEMERAL, 1, 3, 0xff, 0xff],
        vec![TAG_EPHEMERAL, 0x02, 0x02, 0x02], // looks like a TAG_UPDATE payload
        vec![TAG_ASSET_NOTIFY],
    ] {
        rogue.send(Message::Binary(bad.into())).await.unwrap();
    }

    // A -> B and B -> A.
    let from_a = cursor_frame(1, 1.5);
    let seen_b = deliver(&a, &pid, &from_a, &mut rx_b).await;
    let from_b = cursor_frame(2, 7.0);
    let seen_a = deliver(&b, &pid, &from_b, &mut rx_a).await;

    tokio::time::sleep(Duration::from_millis(300)).await;
    let mut all = seen_a;
    all.extend(seen_b);
    while let Ok(f) = rx_a.try_recv() {
        all.push(f.bytes.to_vec());
    }
    while let Ok(f) = rx_b.try_recv() {
        all.push(f.bytes.to_vec());
    }
    assert!(
        all.iter().all(|f| *f == from_a || *f == from_b),
        "only well-formed frames reach local clients: {all:?}"
    );
    assert_eq!(counts(), before, "ephemeral frames are never persisted");

    // The scene still syncs after the presence traffic.
    b.scene
        .write_ops(
            &pid,
            &ops(r#"[{"op":"create","kind":"NotebookDoc","meta":{"title":"From B"}}]"#),
            Origin::Local,
        )
        .await
        .unwrap();
    b.mgr.notify_local_change(&pid);
    wait_until("A receives B's write", || async {
        a.rows(&pid).await.len() == 3
    })
    .await;
}

#[tokio::test]
async fn a_room_loop_never_echoes_hub_frames_back() {
    let tmp = tempfile::TempDir::new().unwrap();
    let relay = start_relay(tmp.path()).await;
    let a = peer(&tmp.path().join("a.db"));
    let b = peer(&tmp.path().join("b.db"));
    let pid = a.new_project("Echo");
    let invite = a.mgr.share(&pid, &relay.url, None).await.unwrap();
    b.mgr.join(&invite.format()).await.unwrap();

    let hub_a = a.mgr.scene_hub(&pid);
    let mut rx_a = hub_a.subscribe();
    let mut rx_b = b.mgr.scene_hub(&pid).subscribe();
    let frame = cursor_frame(3, 2.0);
    deliver(&a, &pid, &frame, &mut rx_b).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    // rx_a sees A's own publishes (from local participants); nothing may come back via the relay.
    let mut senders = std::collections::HashSet::new();
    while let Ok(f) = rx_a.try_recv() {
        senders.insert(f.from);
    }
    assert_eq!(
        senders.len(),
        1,
        "frames came back from the relay: {senders:?}"
    );
}
