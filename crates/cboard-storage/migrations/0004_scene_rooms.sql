-- M3A: each shared project gets a second relay room that carries its scene document, next to the
-- legacy room in project_sync_rooms (graph, boards, journal, project metadata), which is unchanged.
-- relay_url comes from the project's project_sync_rooms row. The relay gives every room its own
-- token, so the scene room stores its own share_token.
CREATE TABLE project_scene_rooms (
  project_id TEXT PRIMARY KEY REFERENCES projects(id) ON DELETE CASCADE,
  room_id TEXT NOT NULL UNIQUE,
  share_token TEXT NOT NULL,
  last_synced_vv BLOB NOT NULL DEFAULT X'',
  updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);
