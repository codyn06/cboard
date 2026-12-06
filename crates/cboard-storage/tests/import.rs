//! Integration tests for Postgres export -> local SQLite import (`cboard-storage::import`).

use base64::Engine;
use cboard_core::{ids::Id, time::Timestamp};
use cboard_storage::{
    boards,
    graph::read::{GraphQuery, Reader},
    import::import_bundle,
    migrate::migrate,
    users, Db,
};
use serde_json::json;
use sha2::{Digest, Sha256};

fn png_bytes_and_sha() -> (Vec<u8>, String, String) {
    // Minimal 1x1 PNG bytes.
    let bytes = vec![
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44,
        0x52,
    ];
    let sha = format!("{:x}", Sha256::digest(&bytes));
    let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
    (bytes, sha, b64)
}

fn sample_bundle() -> serde_json::Value {
    // Use UUIDv4 for owner and default human board (matching Supabase Auth + gen_random_uuid()).
    let owner_v4 = "550e8400-e29b-41d4-a716-446655440000";
    let agent_id = "019a4000-0000-7000-8000-000000000099";
    let project_active = "019a4000-0000-7000-8000-000000000011";
    let project_archived = "019a4000-0000-7000-8000-000000000022";
    let board_human_v4 = "6ba7b810-9dad-41d1-80b4-00c04fd430c8";
    let board_ai_v4 = "6ba7b811-9dad-41d1-80b4-00c04fd430c9";
    let node_a = "019a4000-0000-7000-8000-000000000101";
    let node_b = "019a4000-0000-7000-8000-000000000102";
    let edge_ab = "019a4000-0000-7000-8000-000000000201";
    let journal_id = "019a4000-0000-7000-8000-000000000301";
    let lifecycle_id = "7ba7b811-9dad-41d1-80b4-00c04fd430aa";
    let (png_bytes, png_sha, png_b64) = png_bytes_and_sha();

    json!({
        "format_version": 1,
        "exported_at": "2026-12-06T12:00:00.000Z",
        "owner": {
            "id": owner_v4,
            "email": "owner@example.com",
            "display_name": "Cody",
            "created_at": "2026-11-01T10:00:00.123Z"
        },
        "projects": [
            {
                "project": {
                    "id": project_active,
                    "title": "Active Workspace",
                    "visibility": "private",
                    "owner_id": owner_v4,
                    "archived_at": null,
                    "archived_visibility": null
                },
                "project_members": [
                    {
                        "project_id": project_active,
                        "user_id": owner_v4,
                        "role": "owner",
                        "removed_at": null
                    }
                ],
                "project_lifecycle_events": [
                    {
                        "id": lifecycle_id,
                        "project_id": project_active,
                        "project_name": "Active Workspace",
                        "action": "rename",
                        "actor_id": owner_v4,
                        "at": "2026-11-02T08:00:00.000Z",
                        "old_value": "Old Name",
                        "new_value": "Active Workspace"
                    }
                ],
                "graph_sequences": [
                    { "project_id": project_active, "revision": 1 }
                ],
                "graph_contributions": [
                    {
                        "project_id": project_active,
                        "id": "contrib-001",
                        "actor_id": agent_id,
                        "digest": "abc123",
                        "receipt": { "status": "applied", "graph_revision": 1 },
                        "graph_revision": 1,
                        "applied_by": "Reviewer",
                        "created_at": "2026-11-03T09:00:00.000Z"
                    }
                ],
                "graph_node_heads": [
                    { "project_id": project_active, "id": node_a, "revision": 1 },
                    { "project_id": project_active, "id": node_b, "revision": 1 }
                ],
                "graph_nodes": [
                    {
                        "project_id": project_active,
                        "id": node_a,
                        "revision": 1,
                        "type": "decision",
                        "title": "Adopt SQLite local storage",
                        "body": "Use bundled rusqlite with FTS5 full-text search for local-first operation.",
                        "aliases": ["sqlite-storage"],
                        "status": "accepted",
                        "namespace": "default",
                        "client_key": "dec-sqlite",
                        "properties": { "owner": "cody" },
                        "derivation": "extracted",
                        "lifecycle": "active",
                        "reason": null,
                        "merged_into": null,
                        "created_by": agent_id,
                        "contribution_id": "contrib-001",
                        "graph_revision": 1,
                        "created_at": "2026-11-03T09:00:00.000Z"
                    },
                    {
                        "project_id": project_active,
                        "id": node_b,
                        "revision": 1,
                        "type": "requirement",
                        "title": "Offline capability",
                        "body": "Must run locally without any external database.",
                        "aliases": [],
                        "status": "active",
                        "namespace": "default",
                        "client_key": null,
                        "properties": {},
                        "derivation": "extracted",
                        "lifecycle": "active",
                        "reason": null,
                        "merged_into": null,
                        "created_by": agent_id,
                        "contribution_id": "contrib-001",
                        "graph_revision": 1,
                        "created_at": "2026-11-03T09:00:00.000Z"
                    }
                ],
                "graph_edge_heads": [
                    { "project_id": project_active, "id": edge_ab, "revision": 1 }
                ],
                "graph_edges": [
                    {
                        "project_id": project_active,
                        "id": edge_ab,
                        "revision": 1,
                        "type": "implements",
                        "from_id": node_a,
                        "to_id": node_b,
                        "properties": {},
                        "derivation": "extracted",
                        "lifecycle": "active",
                        "reason": null,
                        "created_by": agent_id,
                        "contribution_id": "contrib-001",
                        "graph_revision": 1,
                        "created_at": "2026-11-03T09:00:00.000Z"
                    }
                ],
                "graph_node_provenance": [
                    {
                        "project_id": project_active,
                        "id": node_a,
                        "revision": 1,
                        "ordinal": 0,
                        "locator": { "kind": "note", "ref": "adr-001" }
                    }
                ],
                "graph_edge_provenance": [],
                "graph_identities": [
                    {
                        "project_id": project_active,
                        "id": node_a,
                        "namespace": "default",
                        "client_key": "dec-sqlite"
                    }
                ],
                "graph_node_public": [],
                "graph_code_retention": [],
                "whiteboards": [
                    // Deliberately place AI board before human board to test sort order.
                    {
                        "id": board_ai_v4,
                        "project_id": project_active,
                        "surface": "ai",
                        "name": "AI board",
                        "archived": false,
                        "created_by": owner_v4,
                        "created_by_kind": "system",
                        "source_board_ids": [board_human_v4],
                        "created_at": "2026-11-01T10:00:01.000Z"
                    },
                    {
                        "id": board_human_v4,
                        "project_id": project_active,
                        "surface": "human",
                        "name": "Human board",
                        "archived": false,
                        "created_by": owner_v4,
                        "created_by_kind": "system",
                        "source_board_ids": null,
                        "created_at": "2026-11-01T10:00:00.000Z"
                    }
                ],
                "whiteboard_seq": [
                    { "board_id": board_human_v4, "seq": 10 },
                    { "board_id": board_ai_v4, "seq": 5 }
                ],
                "whiteboard_elements": [
                    // Sparse seq (10) on human board
                    {
                        "board_id": board_human_v4,
                        "element_id": "rect-1",
                        "version": 4,
                        "version_nonce": 12345,
                        "index": "a0",
                        "is_deleted": false,
                        "data": { "id": "rect-1", "type": "rectangle", "version": 4, "versionNonce": 12345 },
                        "author_kind": "human",
                        "author_id": owner_v4,
                        "last_editor_kind": "human",
                        "last_editor_id": owner_v4,
                        "last_human_edit_at": "2026-11-04T12:00:00.000Z",
                        "derived_from": null,
                        "seq": 10
                    },
                    // Cross-author edit at version == 1 on AI board (agent created, human edited)
                    {
                        "board_id": board_ai_v4,
                        "element_id": "agent-box-1",
                        "version": 1,
                        "version_nonce": 777,
                        "index": "a0",
                        "is_deleted": false,
                        "data": { "id": "agent-box-1", "type": "rectangle", "version": 1, "versionNonce": 777 },
                        "author_kind": "agent",
                        "author_id": agent_id,
                        "last_editor_kind": "human",
                        "last_editor_id": owner_v4,
                        "last_human_edit_at": "2026-11-04T13:00:00.000Z",
                        "derived_from": null,
                        "seq": 5
                    }
                ],
                "whiteboard_element_log": [],
                "whiteboard_files": [
                    {
                        "board_id": board_human_v4,
                        "sha256": png_sha,
                        "mime": "image/png",
                        "byte_size": png_bytes.len(),
                        "data": png_b64,
                        "created_by": owner_v4,
                        "author_kind": "human",
                        "created_at": "2026-11-04T12:00:00.000Z"
                    }
                ],
                "journal_entries": [
                    {
                        "id": journal_id,
                        "project_id": project_active,
                        "journal": "human",
                        "author_kind": "human",
                        "author_id": owner_v4,
                        "kind": "did",
                        "title": "Shipped local port",
                        "body_md": "Verified SQLite import.",
                        "tags": ["migration", "sqlite"],
                        "done_at": null,
                        "archived_at": null,
                        "created_at": "2026-11-05T14:00:00.000Z",
                        "updated_at": "2026-11-05T14:05:00.000Z"
                    }
                ]
            },
            {
                "project": {
                    "id": project_archived,
                    "title": "Archived Project",
                    "visibility": "private",
                    "owner_id": owner_v4,
                    "archived_at": "2026-11-06T00:00:00.000Z",
                    "archived_visibility": "public"
                },
                "project_members": [],
                "project_lifecycle_events": [],
                "graph_sequences": [],
                "graph_contributions": [],
                "graph_node_heads": [],
                "graph_edge_heads": [],
                "graph_nodes": [],
                "graph_edges": [],
                "graph_node_provenance": [],
                "graph_edge_provenance": [],
                "graph_identities": [],
                "graph_node_public": [],
                "graph_code_retention": [],
                "whiteboards": [],
                "whiteboard_seq": [],
                "whiteboard_elements": [],
                "whiteboard_element_log": [],
                "whiteboard_files": [],
                "journal_entries": []
            }
        ]
    })
}

#[test]
fn import_adopts_v4_owner_populates_fts_and_is_idempotent() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("cboard.db")).unwrap();
    migrate(&db).unwrap();

    let bundle = sample_bundle();
    let report = import_bundle(&db, &bundle).unwrap();
    assert_eq!(report.owner_id, "550e8400-e29b-41d4-a716-446655440000");
    assert!(!report.remapped_owner);
    assert_eq!(report.tables["projects"].imported, 2);
    assert_eq!(report.tables["graph_nodes"].imported, 2);
    assert_eq!(report.tables["graph_edges"].imported, 1);
    assert_eq!(report.tables["whiteboards"].imported, 2);
    assert_eq!(report.tables["whiteboard_elements"].imported, 2);
    assert_eq!(report.tables["whiteboard_files"].imported, 1);
    assert_eq!(report.tables["journal_entries"].imported, 1);

    // Verify FTS5 search finds the imported node.
    let project_id = "019a4000-0000-7000-8000-000000000011";
    let conn = db.reader().unwrap();
    let reader = Reader::new(&conn, project_id, true).unwrap();
    let query_res = reader
        .query_graph(&GraphQuery {
            text: Some("rusqlite".to_owned()),
            ..GraphQuery::default()
        })
        .unwrap();
    let nodes = query_res["nodes"].as_array().unwrap();
    assert_eq!(nodes.len(), 1);
    assert_eq!(nodes[0]["title"], "Adopt SQLite local storage");

    // Verify base64 whiteboard file decoded cleanly to BLOB.
    let (png_bytes, png_sha, _) = png_bytes_and_sha();
    let stored = boards::read_file(&conn, "6ba7b810-9dad-41d1-80b4-00c04fd430c8", &png_sha)
        .unwrap()
        .unwrap();
    assert_eq!(stored.data, png_bytes);
    assert_eq!(stored.mime, "image/png");

    // Verify cross-author version=1 element bumped to version=2 and logged cleanly.
    let (ver, last_kind): (i64, String) = conn
        .query_row(
            "SELECT version, last_editor_kind FROM whiteboard_elements
              WHERE board_id = '6ba7b811-9dad-41d1-80b4-00c04fd430c9' AND element_id = 'agent-box-1'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(ver, 2);
    assert_eq!(last_kind, "human");

    // Verify archived project preserved archived_at.
    let archived_at: Option<String> = conn
        .query_row(
            "SELECT archived_at FROM projects WHERE id = '019a4000-0000-7000-8000-000000000022'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(archived_at.as_deref(), Some("2026-11-06T00:00:00.000Z"));
    drop(conn);

    // Second import must be completely idempotent (everything skipped, zero errors).
    let second = import_bundle(&db, &bundle).unwrap();
    assert_eq!(second.tables["users"].imported, 0);
    assert_eq!(second.tables["users"].skipped, 1);
    assert_eq!(second.tables["projects"].imported, 0);
    assert_eq!(second.tables["projects"].skipped, 2);
    assert_eq!(second.tables["graph_nodes"].skipped, 2);
    assert_eq!(second.tables["whiteboard_elements"].skipped, 2);
}

#[test]
fn import_rejects_corrupt_whiteboard_file_sha256() {
    let db = Db::open_in_memory().unwrap();
    migrate(&db).unwrap();
    let mut bundle = sample_bundle();
    bundle["projects"][0]["whiteboard_files"][0]["data"] = json!("AAAA");
    let err = import_bundle(&db, &bundle).unwrap_err();
    assert!(err.to_string().contains("sha256 mismatch"), "{err}");
}

#[test]
fn import_remaps_owner_when_local_user_already_exists() {
    let db = Db::open_in_memory().unwrap();
    migrate(&db).unwrap();
    let local_id = Id::new_v7().to_string();
    db.write(|conn| {
        users::create(
            conn,
            Timestamp::from_unix_ms(1_700_000_000_000),
            &local_id,
            None,
            Some("You"),
        )
    })
    .unwrap();

    let report = import_bundle(&db, &sample_bundle()).unwrap();
    assert!(report.remapped_owner);
    assert_eq!(report.owner_id, local_id);

    let stored_owner: String = db
        .writer()
        .query_row(
            "SELECT owner_id FROM projects WHERE id = '019a4000-0000-7000-8000-000000000011'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(stored_owner, local_id);
}
