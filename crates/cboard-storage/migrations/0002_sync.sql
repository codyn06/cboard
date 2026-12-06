-- Phase 3: Local-first CRDT sync state per linked project (loro snapshot + version vector).
PRAGMA foreign_keys = ON;

CREATE TABLE project_sync_rooms (
  project_id TEXT PRIMARY KEY REFERENCES projects(id) ON DELETE CASCADE,
  room_id TEXT NOT NULL UNIQUE,
  relay_url TEXT NOT NULL,
  share_token TEXT NOT NULL,
  peer_id INTEGER NOT NULL,
  loro_snapshot BLOB NOT NULL,
  last_synced_vv BLOB NOT NULL,
  updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);
