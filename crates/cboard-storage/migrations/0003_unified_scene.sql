-- Milestone 2: unified scene layer. Human-editable content (notebooks, journal, canvas, PDF
-- annotation, design studio) lives in a per-project Loro document (the source of truth for the
-- scene); the tables below persist that document and project it for indexed reads. The agent
-- knowledge graph tables are untouched (D-17). Legacy whiteboard and journal tables stay intact.
PRAGMA foreign_keys = ON;

-- Latest compacted Loro snapshot per project. migrated_legacy marks that the legacy migration
-- (Phase A) produced this row; peer_id is this installation's Loro peer for the project.
CREATE TABLE project_crdt_state (
  project_id TEXT PRIMARY KEY REFERENCES projects(id) ON DELETE CASCADE,
  snapshot BLOB NOT NULL,
  peer_id INTEGER NOT NULL CHECK (peer_id > 0),
  migrated_legacy INTEGER NOT NULL DEFAULT 0 CHECK (migrated_legacy IN (0, 1)),
  updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

-- Loro updates applied after the snapshot, replayed in seq order on load; folded into the
-- snapshot (and deleted) by compaction in the same transaction.
CREATE TABLE project_crdt_oplog (
  project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  seq INTEGER NOT NULL CHECK (seq >= 1),
  update_blob BLOB NOT NULL,
  origin TEXT NOT NULL CHECK (origin IN ('local', 'agent', 'remote', 'migration')),
  created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
  PRIMARY KEY (project_id, seq)
);

-- Read projection of the scene tree, rebuilt from the Loro document after every write or import.
-- valid = 0: the node's kind or placement breaks the scene rules (e.g. from a remote peer); it is
-- kept for inspection but skipped by queries, links and search.
CREATE TABLE scene_nodes (
  project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  node_id TEXT NOT NULL,
  parent_id TEXT,
  kind TEXT NOT NULL,
  position INTEGER NOT NULL,
  depth INTEGER NOT NULL,
  title TEXT NOT NULL DEFAULT '',
  text TEXT NOT NULL DEFAULT '',
  meta TEXT NOT NULL CHECK (json_valid(meta)),
  legacy_id TEXT,
  valid INTEGER NOT NULL CHECK (valid IN (0, 1)),
  PRIMARY KEY (project_id, node_id)
);
CREATE INDEX scene_nodes_children ON scene_nodes(project_id, parent_id, position);
CREATE INDEX scene_nodes_kind ON scene_nodes(project_id, kind);
CREATE INDEX scene_nodes_legacy ON scene_nodes(project_id, legacy_id) WHERE legacy_id IS NOT NULL;

-- [[wikilink:<id>]] / [[cite:<id>]] references from valid scene nodes. target_layer says what
-- the target resolved to at projection time: a graph node, a scene node, or nothing known.
CREATE TABLE scene_links (
  project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  source_node_id TEXT NOT NULL,
  link_kind TEXT NOT NULL CHECK (link_kind IN ('wikilink', 'cite')),
  target TEXT NOT NULL,
  target_layer TEXT NOT NULL CHECK (target_layer IN ('graph', 'scene', 'unknown')),
  PRIMARY KEY (project_id, source_node_id, link_kind, target)
);
CREATE INDEX scene_links_target ON scene_links(project_id, target);

CREATE VIRTUAL TABLE scene_nodes_fts USING fts5(
  title, text,
  content = '', contentless_delete = 1,
  tokenize = 'trigram'
);

CREATE TRIGGER scene_nodes_fts_insert AFTER INSERT ON scene_nodes WHEN NEW.valid = 1
BEGIN INSERT INTO scene_nodes_fts(rowid, title, text) VALUES (NEW.rowid, NEW.title, NEW.text); END;
CREATE TRIGGER scene_nodes_fts_delete AFTER DELETE ON scene_nodes WHEN OLD.valid = 1
BEGIN DELETE FROM scene_nodes_fts WHERE rowid = OLD.rowid; END;
CREATE TRIGGER scene_nodes_fts_update AFTER UPDATE ON scene_nodes
BEGIN
  DELETE FROM scene_nodes_fts WHERE OLD.valid = 1 AND rowid = OLD.rowid;
  INSERT INTO scene_nodes_fts(rowid, title, text) SELECT NEW.rowid, NEW.title, NEW.text WHERE NEW.valid = 1;
END;

-- Content-addressed project files (images, PDFs, fonts); generalizes whiteboard_files.
-- sha256 = hex(sha256(data)) is verified in Rust.
CREATE TABLE project_assets (
  project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  sha256 TEXT NOT NULL CHECK (length(sha256) = 64 AND sha256 NOT GLOB '*[^0-9a-f]*'),
  mime TEXT NOT NULL CHECK (mime IN (
    'image/png', 'image/jpeg', 'image/webp', 'image/gif', 'image/svg+xml',
    'application/pdf', 'font/woff2', 'font/woff', 'font/ttf', 'font/otf')),
  asset_kind TEXT NOT NULL CHECK (asset_kind IN ('image', 'pdf', 'font')),
  byte_size INTEGER NOT NULL CHECK (byte_size BETWEEN 1 AND 52428800),
  data BLOB NOT NULL,
  created_by TEXT NOT NULL,
  author_kind TEXT NOT NULL CHECK (author_kind IN ('human', 'agent')),
  created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
  CHECK (typeof(data) = 'blob' AND length(data) = byte_size),
  PRIMARY KEY (project_id, sha256)
);

-- Lossless copy of existing whiteboard files, and of every file added later while the legacy
-- whiteboard UI is still in use (Option B: apps/web keeps writing whiteboard_files).
INSERT OR IGNORE INTO project_assets
  (project_id, sha256, mime, asset_kind, byte_size, data, created_by, author_kind, created_at)
SELECT w.project_id, f.sha256, f.mime, 'image', f.byte_size, f.data, f.created_by, f.author_kind, f.created_at
  FROM whiteboard_files f JOIN whiteboards w ON w.id = f.board_id;

CREATE TRIGGER whiteboard_files_to_project_assets AFTER INSERT ON whiteboard_files
BEGIN
  INSERT OR IGNORE INTO project_assets
    (project_id, sha256, mime, asset_kind, byte_size, data, created_by, author_kind, created_at)
  SELECT w.project_id, NEW.sha256, NEW.mime, 'image', NEW.byte_size, NEW.data, NEW.created_by, NEW.author_kind, NEW.created_at
    FROM whiteboards w WHERE w.id = NEW.board_id;
END;
