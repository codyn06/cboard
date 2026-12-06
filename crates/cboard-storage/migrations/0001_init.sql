-- cboard local (Rust + SQLite) schema: ticket 1b. Source of truth for crates/cboard-storage/migrations/0001_init.sql (ticket 2a).
-- Translated from packages/postgres/migrations 001-025 (kept tables only; see translation.md section 2 for drop/keep per migration).
-- Rules (spec section 3 + 8.2):
--  * Loads in the stock sqlite3 CLI (>= 3.44): no REGEXP, no application-defined function anywhere in DDL. Only core SQL,
--    core json functions and FTS5. similarity() and norm_title() are registered by Rust and used only in queries.
--  * UUIDs are TEXT, lowercase, hyphenated (validated in Rust, cboard-core ids.rs). Timestamps are TEXT 'YYYY-MM-DDTHH:MM:SS.mmmZ'
--    (UTC, ms); Rust writes them explicitly through the Clock seam, the DEFAULTs are a backstop only.
--  * Booleans are INTEGER 0/1. jsonb and text[] are JSON text with json_valid / json_type CHECKs.
--  * Every RAISE message starts with a stable code prefix parsed by the storage layer into a typed DbError:
--      CB400 bad input, CB403 forbidden, CB404 not found, CB409 conflict, CB413 quota, CB451 project archived,
--      CB500 internal invariant (append-only row touched, head skipped a revision): a bug, mapped to 500 INTERNAL.
--    Two CHECKs carry the prefix in their constraint name instead ("CHECK constraint failed: CB400:too_large").
--  * SQLite BEFORE triggers cannot assign NEW.*: values the PL/pgSQL triggers used to set (element seq, last_editor on insert,
--    last_human_edit_at, journal updated_at, default boards, ids) are set by Rust; the triggers here only verify them.
PRAGMA foreign_keys = ON;

-- ───────────────────────── accounts and projects (004, 009, 013, 022) ─────────────────────────

-- 009. email is nullable in local mode (single user, spec 8.1 item 4); format is validated in Rust.
CREATE TABLE users (
  id TEXT PRIMARY KEY,
  email TEXT UNIQUE CHECK (email IS NULL OR (email = lower(email) AND email GLOB '?*@?*' AND email NOT GLOB '*[ ' || char(9, 10, 13) || ']*')),
  display_name TEXT CHECK (display_name IS NULL OR length(display_name) <= 200),
  created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

-- 009. Kept for parity (Supabase identities); empty in local mode.
CREATE TABLE auth_identities (
  provider TEXT NOT NULL CHECK (provider IN ('supabase')),
  subject TEXT NOT NULL CHECK (length(subject) BETWEEN 1 AND 255),
  user_id TEXT NOT NULL REFERENCES users(id),
  created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
  PRIMARY KEY (provider, subject),
  UNIQUE (provider, user_id)
);

-- 004 + 013 (archived_at, archived_visibility, archived pair).
CREATE TABLE projects (
  id TEXT PRIMARY KEY,
  title TEXT NOT NULL,
  visibility TEXT NOT NULL CHECK (visibility IN ('private', 'public')),
  owner_id TEXT NOT NULL,
  archived_at TEXT,
  archived_visibility TEXT CHECK (archived_visibility IN ('private', 'public')),
  CONSTRAINT projects_archived_pair CHECK ((archived_at IS NULL) = (archived_visibility IS NULL))
);
CREATE INDEX projects_owner ON projects(owner_id);

-- 004. Roles as in Postgres; local mode only ever writes 'owner'.
CREATE TABLE project_members (
  project_id TEXT NOT NULL REFERENCES projects(id),
  user_id TEXT NOT NULL,
  role TEXT NOT NULL CHECK (role IN ('owner', 'admin', 'editor', 'viewer')),
  removed_at TEXT,
  PRIMARY KEY (project_id, user_id)
);

-- 013 + 022. Outlives the project: project_id is deliberately not a foreign key. Append-only, never deletable.
CREATE TABLE project_lifecycle_events (
  id TEXT PRIMARY KEY,
  project_id TEXT NOT NULL,
  project_name TEXT NOT NULL,
  action TEXT NOT NULL CHECK (action IN ('archive', 'restore', 'delete', 'rename', 'visibility')),
  actor_id TEXT NOT NULL,
  at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
  old_value TEXT,
  new_value TEXT
);
CREATE INDEX project_lifecycle_events_project ON project_lifecycle_events(project_id);

-- Replaces the Postgres transaction-local setting cboard.project_delete (013/017 deny_mutation). Rust's delete_project inserts the
-- project id as the first statement of its BEGIN IMMEDIATE transaction and deletes it as the last one, so a committed row never
-- exists. Append-only guards let a DELETE through only for rows of a project listed here.
CREATE TABLE project_delete_guard (
  project_id TEXT PRIMARY KEY
);

-- ───────────────────────── agent access (005, 008, 010) ─────────────────────────

CREATE TABLE agent_clients (
  id TEXT PRIMARY KEY,
  user_id TEXT NOT NULL,
  label TEXT NOT NULL,
  UNIQUE (id, user_id)
);

-- scopes: JSON array, subset of the five scopes (008), checked by trigger agent_grants_scopes (no subqueries in CHECK).
CREATE TABLE agent_grants (
  id TEXT PRIMARY KEY,
  client_id TEXT NOT NULL,
  project_id TEXT NOT NULL,
  user_id TEXT NOT NULL,
  scopes TEXT NOT NULL CHECK (json_valid(scopes) AND json_type(scopes) = 'array'),
  revoked_at TEXT,
  FOREIGN KEY (client_id, user_id) REFERENCES agent_clients(id, user_id),
  FOREIGN KEY (project_id, user_id) REFERENCES project_members(project_id, user_id)
);
CREATE INDEX agent_grants_project ON agent_grants(project_id);

CREATE TABLE access_tokens (
  id TEXT PRIMARY KEY,
  grant_id TEXT NOT NULL REFERENCES agent_grants(id),
  token_hash TEXT NOT NULL UNIQUE CHECK (length(token_hash) = 64 AND token_hash NOT GLOB '*[^0-9a-f]*'),
  expires_at TEXT NOT NULL,
  revoked_at TEXT,
  created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);
CREATE INDEX access_tokens_grant ON access_tokens(grant_id);

-- ───────────────────────── typed graph (006, 014, 016, 017, 021) ─────────────────────────

CREATE TABLE graph_node_types (type TEXT PRIMARY KEY, layer TEXT NOT NULL);
INSERT INTO graph_node_types(type, layer) VALUES
  ('question', 'research'), ('source', 'research'), ('excerpt', 'research'), ('claim', 'research'),
  ('hypothesis', 'research'), ('idea', 'research'), ('requirement', 'planning'), ('acceptance_criterion', 'planning'),
  ('decision', 'planning'), ('plan', 'planning'), ('milestone', 'planning'), ('task', 'planning'), ('risk', 'planning'),
  ('open_issue', 'planning'), ('status_update', 'handoff'), ('handoff_note', 'handoff'), ('board_interpretation', 'whiteboard'),
  ('repository', 'project_context'), ('module', 'project_context'), ('file', 'project_context'), ('symbol', 'project_context'),
  ('dependency', 'project_context'), ('config', 'project_context'),
  ('document_page', 'documents');

CREATE TABLE graph_relation_types (type TEXT PRIMARY KEY);
INSERT INTO graph_relation_types(type) VALUES
  ('supports'), ('contradicts'), ('qualifies'), ('derived_from'), ('answers'), ('implements'), ('depends_on'),
  ('blocks'), ('supersedes'), ('part_of'), ('mentions'), ('contains'), ('imports'), ('calls'), ('references'), ('tests'), ('amends');

-- graph_revision counter per project. Created lazily (first contribution or publish mark), then advances by exactly one.
CREATE TABLE graph_sequences (
  project_id TEXT PRIMARY KEY REFERENCES projects(id),
  revision INTEGER NOT NULL CHECK (revision >= 0)
);

-- receipt: JSON object. id is the client-chosen contribution id (text, not a uuid).
CREATE TABLE graph_contributions (
  project_id TEXT NOT NULL REFERENCES projects(id),
  id TEXT NOT NULL,
  actor_id TEXT NOT NULL,
  digest TEXT NOT NULL,
  receipt TEXT NOT NULL CHECK (json_valid(receipt) AND json_type(receipt) = 'object'),
  graph_revision INTEGER NOT NULL,
  applied_by TEXT NOT NULL DEFAULT 'Reviewer' CHECK (applied_by = 'Reviewer'),
  created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
  PRIMARY KEY (project_id, id)
);
-- 016 (DESC columns as in Postgres; SQLite scans either direction).
CREATE INDEX graph_contributions_recent ON graph_contributions(project_id, created_at DESC, id DESC);

CREATE TABLE graph_node_heads (
  project_id TEXT NOT NULL REFERENCES projects(id),
  id TEXT NOT NULL,
  revision INTEGER NOT NULL CHECK (revision > 0),
  PRIMARY KEY (project_id, id),
  FOREIGN KEY (project_id, id, revision) REFERENCES graph_nodes(project_id, id, revision) DEFERRABLE INITIALLY DEFERRED
);
CREATE TABLE graph_edge_heads (
  project_id TEXT NOT NULL REFERENCES projects(id),
  id TEXT NOT NULL,
  revision INTEGER NOT NULL CHECK (revision > 0),
  PRIMARY KEY (project_id, id),
  FOREIGN KEY (project_id, id, revision) REFERENCES graph_edges(project_id, id, revision) DEFERRABLE INITIALLY DEFERRED
);

-- row_id: explicit INTEGER PRIMARY KEY so FTS rowids survive VACUUM (an implicit rowid may be renumbered). The Postgres
-- primary key (project_id,id,revision) is the UNIQUE key below and remains the foreign-key target.
-- 014: body limit 32768 bytes for document_page, 8192 otherwise. aliases: JSON array of strings. properties: JSON object.
-- The Postgres generated tsvector column `search` is replaced by graph_nodes_fts / graph_nodes_tri (see search.md).
CREATE TABLE graph_nodes (
  row_id INTEGER PRIMARY KEY,
  project_id TEXT NOT NULL,
  id TEXT NOT NULL,
  revision INTEGER NOT NULL CHECK (revision > 0),
  type TEXT NOT NULL REFERENCES graph_node_types(type),
  title TEXT NOT NULL CHECK (octet_length(title) <= 1200),
  body TEXT NOT NULL,
  aliases TEXT NOT NULL CHECK (json_valid(aliases) AND json_type(aliases) = 'array'),
  status TEXT,
  namespace TEXT NOT NULL,
  client_key TEXT,
  properties TEXT NOT NULL CHECK (json_valid(properties) AND json_type(properties) = 'object'),
  derivation TEXT NOT NULL CHECK (derivation IN ('extracted', 'inferred', 'ambiguous')),
  lifecycle TEXT NOT NULL CHECK (lifecycle IN ('active', 'superseded', 'merged_into', 'withdrawn')),
  reason TEXT,
  merged_into TEXT,
  created_by TEXT NOT NULL,
  contribution_id TEXT NOT NULL,
  graph_revision INTEGER NOT NULL,
  created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
  UNIQUE (project_id, id, revision),
  CONSTRAINT graph_nodes_body_check CHECK (octet_length(body) <= CASE WHEN type = 'document_page' THEN 32768 ELSE 8192 END),
  CONSTRAINT graph_nodes_withdrawn_reason CHECK (lifecycle <> 'withdrawn' OR length(trim(coalesce(reason, ''))) > 0),
  CONSTRAINT graph_nodes_merged_pair CHECK ((lifecycle = 'merged_into') = (merged_into IS NOT NULL)),
  FOREIGN KEY (project_id, id) REFERENCES graph_node_heads(project_id, id) DEFERRABLE INITIALLY DEFERRED,
  FOREIGN KEY (project_id, contribution_id) REFERENCES graph_contributions(project_id, id) DEFERRABLE INITIALLY DEFERRED,
  FOREIGN KEY (project_id, merged_into) REFERENCES graph_node_heads(project_id, id) DEFERRABLE INITIALLY DEFERRED
);
CREATE INDEX graph_nodes_changed ON graph_nodes(project_id, graph_revision);
CREATE INDEX graph_nodes_contribution ON graph_nodes(project_id, contribution_id);
-- Replaces the btree side of the pg_trgm GIN index for the per-type duplicate probe (contributions.ts:384).
CREATE INDEX graph_nodes_type ON graph_nodes(project_id, type);

CREATE TABLE graph_edges (
  project_id TEXT NOT NULL,
  id TEXT NOT NULL,
  revision INTEGER NOT NULL CHECK (revision > 0),
  type TEXT NOT NULL REFERENCES graph_relation_types(type),
  from_id TEXT NOT NULL,
  to_id TEXT NOT NULL,
  properties TEXT NOT NULL CHECK (json_valid(properties) AND json_type(properties) = 'object'),
  derivation TEXT NOT NULL CHECK (derivation IN ('extracted', 'inferred', 'ambiguous')),
  lifecycle TEXT NOT NULL CHECK (lifecycle IN ('active', 'superseded', 'merged_into', 'withdrawn')),
  reason TEXT,
  created_by TEXT NOT NULL,
  contribution_id TEXT NOT NULL,
  graph_revision INTEGER NOT NULL,
  created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
  PRIMARY KEY (project_id, id, revision),
  CONSTRAINT graph_edges_withdrawn_reason CHECK (lifecycle <> 'withdrawn' OR length(trim(coalesce(reason, ''))) > 0),
  FOREIGN KEY (project_id, id) REFERENCES graph_edge_heads(project_id, id) DEFERRABLE INITIALLY DEFERRED,
  FOREIGN KEY (project_id, from_id) REFERENCES graph_node_heads(project_id, id) DEFERRABLE INITIALLY DEFERRED,
  FOREIGN KEY (project_id, to_id) REFERENCES graph_node_heads(project_id, id) DEFERRABLE INITIALLY DEFERRED,
  FOREIGN KEY (project_id, contribution_id) REFERENCES graph_contributions(project_id, id) DEFERRABLE INITIALLY DEFERRED
);
CREATE INDEX graph_edges_from ON graph_edges(project_id, from_id);
CREATE INDEX graph_edges_to ON graph_edges(project_id, to_id);
CREATE INDEX graph_edges_changed ON graph_edges(project_id, graph_revision);
CREATE INDEX graph_edges_contribution ON graph_edges(project_id, contribution_id);

-- locator: JSON object ({kind:'repo',...} marks repo-derived provenance). ordinal is 0-based as written by contributions.ts.
CREATE TABLE graph_node_provenance (
  project_id TEXT NOT NULL,
  id TEXT NOT NULL,
  revision INTEGER NOT NULL,
  ordinal INTEGER NOT NULL,
  locator TEXT NOT NULL CHECK (json_valid(locator) AND json_type(locator) = 'object'),
  PRIMARY KEY (project_id, id, revision, ordinal),
  FOREIGN KEY (project_id, id, revision) REFERENCES graph_nodes(project_id, id, revision)
);
CREATE TABLE graph_edge_provenance (
  project_id TEXT NOT NULL,
  id TEXT NOT NULL,
  revision INTEGER NOT NULL,
  ordinal INTEGER NOT NULL,
  locator TEXT NOT NULL CHECK (json_valid(locator) AND json_type(locator) = 'object'),
  PRIMARY KEY (project_id, id, revision, ordinal),
  FOREIGN KEY (project_id, id, revision) REFERENCES graph_edges(project_id, id, revision)
);

CREATE TABLE graph_identities (
  project_id TEXT NOT NULL,
  id TEXT NOT NULL,
  namespace TEXT NOT NULL,
  client_key TEXT NOT NULL,
  PRIMARY KEY (project_id, namespace, client_key),
  FOREIGN KEY (project_id, id) REFERENCES graph_node_heads(project_id, id)
);

-- 021 publish gate. Presence means public. Removed with the project (cascade); unmark is a plain DELETE.
CREATE TABLE graph_node_public (
  project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  node_id TEXT NOT NULL,
  set_by_kind TEXT NOT NULL CHECK (set_by_kind IN ('human', 'agent')),
  set_by TEXT NOT NULL,
  set_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
  graph_revision INTEGER NOT NULL,
  PRIMARY KEY (project_id, node_id)
);

-- 017 (table only; compaction 017/018 is not ported). Stays empty; read by graph_changed_since (read.ts:646).
CREATE TABLE graph_code_retention (
  project_id TEXT PRIMARY KEY REFERENCES projects(id) ON DELETE CASCADE,
  boundary_revision INTEGER NOT NULL CHECK (boundary_revision >= 0),
  node_revisions_removed INTEGER NOT NULL DEFAULT 0,
  edge_revisions_removed INTEGER NOT NULL DEFAULT 0,
  compacted_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
  actor_id TEXT NOT NULL
);

-- Full-text search (search.md). Both tables are maintained only by the triggers below (graph_nodes rows are immutable;
-- the only DELETE is project deletion).
-- graph_nodes_fts: words, Porter stemming, no diacritic folding (closest to Postgres to_tsvector('english', title || ' ' || body)).
CREATE VIRTUAL TABLE graph_nodes_fts USING fts5(
  title, body,
  content = 'graph_nodes', content_rowid = 'row_id',
  tokenize = 'porter unicode61 remove_diacritics 0'
);
-- graph_nodes_tri: substring candidates for the strpos(lower(title||' '||body), lower(q)) test when q has >= 3 characters.
-- Contentless (the indexed text is the concatenation, which is not a column of graph_nodes); contentless_delete needs SQLite >= 3.43.
CREATE VIRTUAL TABLE graph_nodes_tri USING fts5(
  doc,
  content = '', contentless_delete = 1,
  tokenize = 'trigram'
);

-- ───────────────────────── whiteboards (007, 015) ─────────────────────────

-- source_board_ids: NULL or a JSON array of human board ids of the same project (trigger whiteboards_guard_insert/_update).
CREATE TABLE whiteboards (
  id TEXT PRIMARY KEY,
  project_id TEXT NOT NULL REFERENCES projects(id),
  surface TEXT NOT NULL CHECK (surface IN ('human', 'ai')),
  name TEXT NOT NULL CHECK (length(trim(name)) BETWEEN 1 AND 200),
  archived INTEGER NOT NULL DEFAULT 0 CHECK (archived IN (0, 1)),
  created_by TEXT NOT NULL,
  created_by_kind TEXT NOT NULL CHECK (created_by_kind IN ('human', 'agent', 'system')),
  source_board_ids TEXT CHECK (source_board_ids IS NULL OR (json_valid(source_board_ids) AND json_type(source_board_ids) = 'array')),
  created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
  CHECK (surface = 'ai' OR source_board_ids IS NULL)
);
CREATE INDEX whiteboards_project ON whiteboards(project_id);

CREATE TABLE whiteboard_seq (
  board_id TEXT PRIMARY KEY REFERENCES whiteboards(id),
  seq INTEGER NOT NULL CHECK (seq >= 0)
);

-- "index" is a reserved word in SQLite: always quote it. Ordering uses the default BINARY collation (= Postgres COLLATE "C").
CREATE TABLE whiteboard_elements (
  board_id TEXT NOT NULL REFERENCES whiteboards(id),
  element_id TEXT NOT NULL CHECK (length(element_id) BETWEEN 1 AND 128),
  version INTEGER NOT NULL CHECK (version >= 1),
  version_nonce INTEGER NOT NULL,
  "index" TEXT,
  is_deleted INTEGER NOT NULL DEFAULT 0 CHECK (is_deleted IN (0, 1)),
  data TEXT NOT NULL CHECK (json_valid(data)),
  author_kind TEXT NOT NULL CHECK (author_kind IN ('human', 'agent')),
  author_id TEXT NOT NULL,
  last_editor_kind TEXT NOT NULL CHECK (last_editor_kind IN ('human', 'agent')),
  last_editor_id TEXT NOT NULL,
  last_human_edit_at TEXT,
  derived_from TEXT CHECK (derived_from IS NULL OR json_valid(derived_from)),
  seq INTEGER NOT NULL,
  PRIMARY KEY (board_id, element_id),
  CONSTRAINT "CB400:too_large" CHECK (octet_length(data) <= 262144)
);
CREATE INDEX whiteboard_elements_seq ON whiteboard_elements(board_id, seq);

-- Internal history; written only by trigger whiteboard_elements_log_*. Append-only.
CREATE TABLE whiteboard_element_log (
  board_id TEXT NOT NULL,
  element_id TEXT NOT NULL,
  seq INTEGER NOT NULL,
  version INTEGER NOT NULL,
  editor_kind TEXT NOT NULL,
  editor_id TEXT NOT NULL,
  is_deleted INTEGER NOT NULL CHECK (is_deleted IN (0, 1)),
  data TEXT NOT NULL,
  logged_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
  PRIMARY KEY (board_id, seq)
);

-- sha256 = hex(sha256(data)) is verified in Rust (no hash function in stock SQLite). Append-only.
CREATE TABLE whiteboard_files (
  board_id TEXT NOT NULL REFERENCES whiteboards(id),
  sha256 TEXT NOT NULL CHECK (length(sha256) = 64 AND sha256 NOT GLOB '*[^0-9a-f]*'),
  mime TEXT NOT NULL CHECK (mime IN ('image/png', 'image/jpeg', 'image/webp', 'image/gif')),
  byte_size INTEGER NOT NULL CHECK (byte_size BETWEEN 1 AND 5242880),
  data BLOB NOT NULL,
  created_by TEXT NOT NULL,
  author_kind TEXT NOT NULL CHECK (author_kind IN ('human', 'agent')),
  created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
  CHECK (typeof(data) = 'blob' AND length(data) = byte_size),
  PRIMARY KEY (board_id, sha256)
);

-- ───────────────────────── journal (020) ─────────────────────────

-- tags: JSON array of 0..10 strings of 1..40 characters (CHECK for shape and count, trigger for items).
CREATE TABLE journal_entries (
  id TEXT PRIMARY KEY,
  project_id TEXT NOT NULL REFERENCES projects(id),
  journal TEXT NOT NULL CHECK (journal IN ('human', 'ai')),
  author_kind TEXT NOT NULL CHECK (author_kind IN ('human', 'agent')),
  author_id TEXT NOT NULL,
  kind TEXT NOT NULL CHECK (kind IN ('did', 'plan', 'idea', 'note')),
  title TEXT NOT NULL CHECK (length(title) BETWEEN 1 AND 200 AND trim(title) <> ''),
  body_md TEXT NOT NULL DEFAULT '' CHECK (length(body_md) <= 20000),
  tags TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(tags) AND json_type(tags) = 'array' AND json_array_length(tags) <= 10),
  done_at TEXT,
  archived_at TEXT,
  created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
  updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
  CHECK ((journal = 'human') = (author_kind = 'human')),
  CHECK (done_at IS NULL OR kind = 'plan')
);
CREATE INDEX journal_entries_list ON journal_entries(project_id, journal, created_at DESC, id DESC);

-- ═════════════════════════ triggers ═════════════════════════

-- Append-only tables (001/006/007/013 deny_mutation, final definition 017:42). UPDATE always fails; DELETE passes only for rows
-- of a project in project_delete_guard (project deletion). project_lifecycle_events is never deletable.
CREATE TRIGGER graph_nodes_immutable BEFORE UPDATE ON graph_nodes
BEGIN SELECT RAISE(ABORT, 'CB500:UPDATE on graph_nodes is not allowed: table is append-only'); END;
CREATE TRIGGER graph_nodes_no_delete BEFORE DELETE ON graph_nodes
WHEN NOT EXISTS (SELECT 1 FROM project_delete_guard WHERE project_id = OLD.project_id)
BEGIN SELECT RAISE(ABORT, 'CB500:DELETE on graph_nodes is not allowed: table is append-only'); END;

CREATE TRIGGER graph_edges_immutable BEFORE UPDATE ON graph_edges
BEGIN SELECT RAISE(ABORT, 'CB500:UPDATE on graph_edges is not allowed: table is append-only'); END;
CREATE TRIGGER graph_edges_no_delete BEFORE DELETE ON graph_edges
WHEN NOT EXISTS (SELECT 1 FROM project_delete_guard WHERE project_id = OLD.project_id)
BEGIN SELECT RAISE(ABORT, 'CB500:DELETE on graph_edges is not allowed: table is append-only'); END;

CREATE TRIGGER graph_contributions_immutable BEFORE UPDATE ON graph_contributions
BEGIN SELECT RAISE(ABORT, 'CB500:UPDATE on graph_contributions is not allowed: table is append-only'); END;
CREATE TRIGGER graph_contributions_no_delete BEFORE DELETE ON graph_contributions
WHEN NOT EXISTS (SELECT 1 FROM project_delete_guard WHERE project_id = OLD.project_id)
BEGIN SELECT RAISE(ABORT, 'CB500:DELETE on graph_contributions is not allowed: table is append-only'); END;

CREATE TRIGGER graph_node_provenance_immutable BEFORE UPDATE ON graph_node_provenance
BEGIN SELECT RAISE(ABORT, 'CB500:UPDATE on graph_node_provenance is not allowed: table is append-only'); END;
CREATE TRIGGER graph_node_provenance_no_delete BEFORE DELETE ON graph_node_provenance
WHEN NOT EXISTS (SELECT 1 FROM project_delete_guard WHERE project_id = OLD.project_id)
BEGIN SELECT RAISE(ABORT, 'CB500:DELETE on graph_node_provenance is not allowed: table is append-only'); END;

CREATE TRIGGER graph_edge_provenance_immutable BEFORE UPDATE ON graph_edge_provenance
BEGIN SELECT RAISE(ABORT, 'CB500:UPDATE on graph_edge_provenance is not allowed: table is append-only'); END;
CREATE TRIGGER graph_edge_provenance_no_delete BEFORE DELETE ON graph_edge_provenance
WHEN NOT EXISTS (SELECT 1 FROM project_delete_guard WHERE project_id = OLD.project_id)
BEGIN SELECT RAISE(ABORT, 'CB500:DELETE on graph_edge_provenance is not allowed: table is append-only'); END;

CREATE TRIGGER graph_identities_immutable BEFORE UPDATE ON graph_identities
BEGIN SELECT RAISE(ABORT, 'CB500:UPDATE on graph_identities is not allowed: table is append-only'); END;
CREATE TRIGGER graph_identities_no_delete BEFORE DELETE ON graph_identities
WHEN NOT EXISTS (SELECT 1 FROM project_delete_guard WHERE project_id = OLD.project_id)
BEGIN SELECT RAISE(ABORT, 'CB500:DELETE on graph_identities is not allowed: table is append-only'); END;

CREATE TRIGGER whiteboard_files_immutable BEFORE UPDATE ON whiteboard_files
BEGIN SELECT RAISE(ABORT, 'CB500:UPDATE on whiteboard_files is not allowed: table is append-only'); END;
CREATE TRIGGER whiteboard_files_no_delete BEFORE DELETE ON whiteboard_files
WHEN NOT EXISTS (SELECT 1 FROM project_delete_guard g JOIN whiteboards b ON b.project_id = g.project_id WHERE b.id = OLD.board_id)
BEGIN SELECT RAISE(ABORT, 'CB500:DELETE on whiteboard_files is not allowed: table is append-only'); END;

CREATE TRIGGER whiteboard_element_log_immutable BEFORE UPDATE ON whiteboard_element_log
BEGIN SELECT RAISE(ABORT, 'CB500:UPDATE on whiteboard_element_log is not allowed: table is append-only'); END;
CREATE TRIGGER whiteboard_element_log_no_delete BEFORE DELETE ON whiteboard_element_log
WHEN NOT EXISTS (SELECT 1 FROM project_delete_guard g JOIN whiteboards b ON b.project_id = g.project_id WHERE b.id = OLD.board_id)
BEGIN SELECT RAISE(ABORT, 'CB500:DELETE on whiteboard_element_log is not allowed: table is append-only'); END;

CREATE TRIGGER project_lifecycle_events_immutable BEFORE UPDATE ON project_lifecycle_events
BEGIN SELECT RAISE(ABORT, 'CB500:UPDATE on project_lifecycle_events is not allowed: table is append-only'); END;
CREATE TRIGGER project_lifecycle_events_no_delete BEFORE DELETE ON project_lifecycle_events
BEGIN SELECT RAISE(ABORT, 'CB500:DELETE on project_lifecycle_events is not allowed: table is append-only'); END;

-- Graph heads (006 graph_head_advance): advance by exactly one revision, identity fixed; no DELETE outside project deletion.
CREATE TRIGGER graph_node_heads_advance BEFORE UPDATE ON graph_node_heads
WHEN NEW.id <> OLD.id OR NEW.project_id <> OLD.project_id OR NEW.revision <> OLD.revision + 1
BEGIN SELECT RAISE(ABORT, 'CB500:graph head may only advance one revision'); END;
CREATE TRIGGER graph_node_heads_no_delete BEFORE DELETE ON graph_node_heads
WHEN NOT EXISTS (SELECT 1 FROM project_delete_guard WHERE project_id = OLD.project_id)
BEGIN SELECT RAISE(ABORT, 'CB500:DELETE on graph_node_heads is not allowed: table is append-only'); END;
CREATE TRIGGER graph_edge_heads_advance BEFORE UPDATE ON graph_edge_heads
WHEN NEW.id <> OLD.id OR NEW.project_id <> OLD.project_id OR NEW.revision <> OLD.revision + 1
BEGIN SELECT RAISE(ABORT, 'CB500:graph head may only advance one revision'); END;
CREATE TRIGGER graph_edge_heads_no_delete BEFORE DELETE ON graph_edge_heads
WHEN NOT EXISTS (SELECT 1 FROM project_delete_guard WHERE project_id = OLD.project_id)
BEGIN SELECT RAISE(ABORT, 'CB500:DELETE on graph_edge_heads is not allowed: table is append-only'); END;

-- graph_revision sequence: both writers (contributions.ts:763, node-visibility.ts:69) store head + 1. Not in Postgres (it had only
-- CHECK revision >= 0); added because SERIALIZABLE + advisory locks no longer back it up.
CREATE TRIGGER graph_sequences_advance BEFORE UPDATE ON graph_sequences
WHEN NEW.project_id <> OLD.project_id OR NEW.revision <> OLD.revision + 1
BEGIN SELECT RAISE(ABORT, 'CB500:graph sequence may only advance by one'); END;

-- FTS sync (search.md section 2).
CREATE TRIGGER graph_nodes_fts_insert AFTER INSERT ON graph_nodes
BEGIN
  INSERT INTO graph_nodes_fts(rowid, title, body) VALUES (NEW.row_id, NEW.title, NEW.body);
  INSERT INTO graph_nodes_tri(rowid, doc) VALUES (NEW.row_id, NEW.title || ' ' || NEW.body);
END;
CREATE TRIGGER graph_nodes_fts_delete AFTER DELETE ON graph_nodes
BEGIN
  INSERT INTO graph_nodes_fts(graph_nodes_fts, rowid, title, body) VALUES ('delete', OLD.row_id, OLD.title, OLD.body);
  DELETE FROM graph_nodes_tri WHERE rowid = OLD.row_id;
END;

-- Archived projects are read-only (015 cboard_archived_guard_*). Same tables and events as Postgres; DELETE is never guarded.
CREATE TRIGGER graph_contributions_archived_guard BEFORE INSERT ON graph_contributions
WHEN EXISTS (SELECT 1 FROM projects WHERE id = NEW.project_id AND archived_at IS NOT NULL)
BEGIN SELECT RAISE(ABORT, 'CB451:PROJECT_ARCHIVED'); END;
CREATE TRIGGER graph_node_public_archived_guard BEFORE INSERT ON graph_node_public
WHEN EXISTS (SELECT 1 FROM projects WHERE id = NEW.project_id AND archived_at IS NOT NULL)
BEGIN SELECT RAISE(ABORT, 'CB451:PROJECT_ARCHIVED'); END;
CREATE TRIGGER agent_grants_archived_guard BEFORE INSERT ON agent_grants
WHEN EXISTS (SELECT 1 FROM projects WHERE id = NEW.project_id AND archived_at IS NOT NULL)
BEGIN SELECT RAISE(ABORT, 'CB451:PROJECT_ARCHIVED'); END;
CREATE TRIGGER access_tokens_archived_guard BEFORE INSERT ON access_tokens
WHEN EXISTS (SELECT 1 FROM agent_grants g JOIN projects p ON p.id = g.project_id WHERE g.id = NEW.grant_id AND p.archived_at IS NOT NULL)
BEGIN SELECT RAISE(ABORT, 'CB451:PROJECT_ARCHIVED'); END;
CREATE TRIGGER whiteboards_archived_guard_insert BEFORE INSERT ON whiteboards
WHEN EXISTS (SELECT 1 FROM projects WHERE id = NEW.project_id AND archived_at IS NOT NULL)
BEGIN SELECT RAISE(ABORT, 'CB451:PROJECT_ARCHIVED'); END;
CREATE TRIGGER whiteboards_archived_guard_update BEFORE UPDATE ON whiteboards
WHEN EXISTS (SELECT 1 FROM projects WHERE id = NEW.project_id AND archived_at IS NOT NULL)
BEGIN SELECT RAISE(ABORT, 'CB451:PROJECT_ARCHIVED'); END;
CREATE TRIGGER whiteboard_elements_archived_guard_insert BEFORE INSERT ON whiteboard_elements
WHEN EXISTS (SELECT 1 FROM whiteboards b JOIN projects p ON p.id = b.project_id WHERE b.id = NEW.board_id AND p.archived_at IS NOT NULL)
BEGIN SELECT RAISE(ABORT, 'CB451:PROJECT_ARCHIVED'); END;
CREATE TRIGGER whiteboard_elements_archived_guard_update BEFORE UPDATE ON whiteboard_elements
WHEN EXISTS (SELECT 1 FROM whiteboards b JOIN projects p ON p.id = b.project_id WHERE b.id = NEW.board_id AND p.archived_at IS NOT NULL)
BEGIN SELECT RAISE(ABORT, 'CB451:PROJECT_ARCHIVED'); END;
CREATE TRIGGER whiteboard_files_archived_guard BEFORE INSERT ON whiteboard_files
WHEN EXISTS (SELECT 1 FROM whiteboards b JOIN projects p ON p.id = b.project_id WHERE b.id = NEW.board_id AND p.archived_at IS NOT NULL)
BEGIN SELECT RAISE(ABORT, 'CB451:PROJECT_ARCHIVED'); END;
CREATE TRIGGER journal_entries_archived_guard_insert BEFORE INSERT ON journal_entries
WHEN EXISTS (SELECT 1 FROM projects WHERE id = NEW.project_id AND archived_at IS NOT NULL)
BEGIN SELECT RAISE(ABORT, 'CB451:PROJECT_ARCHIVED'); END;
CREATE TRIGGER journal_entries_archived_guard_update BEFORE UPDATE ON journal_entries
WHEN EXISTS (SELECT 1 FROM projects WHERE id = NEW.project_id AND archived_at IS NOT NULL)
BEGIN SELECT RAISE(ABORT, 'CB451:PROJECT_ARCHIVED'); END;

-- Agent grant scopes (005/008 CHECK scopes <@ ARRAY[...]): items from the five scopes, no duplicates, at least one.
CREATE TRIGGER agent_grants_scopes BEFORE INSERT ON agent_grants
WHEN json_array_length(NEW.scopes) = 0
  OR EXISTS (SELECT 1 FROM json_each(NEW.scopes) WHERE type <> 'text'
             OR value NOT IN ('graph:read', 'graph:contribute', 'graph:context', 'board:read', 'board:write'))
  OR (SELECT count(DISTINCT value) FROM json_each(NEW.scopes)) <> json_array_length(NEW.scopes)
BEGIN SELECT RAISE(ABORT, 'CB400:invalid scopes'); END;
CREATE TRIGGER agent_grants_scopes_immutable BEFORE UPDATE OF scopes, client_id, project_id, user_id ON agent_grants
BEGIN SELECT RAISE(ABORT, 'CB500:agent grant identity and scopes are immutable'); END;

-- Whiteboards (007 whiteboard_guard, whiteboard_seq_init, whiteboard_keep_human).
CREATE TRIGGER whiteboards_guard_insert BEFORE INSERT ON whiteboards
BEGIN
  SELECT RAISE(ABORT, 'CB403:an agent cannot create a human board')
   WHERE NEW.created_by_kind = 'agent' AND NEW.surface = 'human';
  SELECT RAISE(ABORT, 'CB400:invalid source board: sources must be human boards of the same project')
   WHERE NEW.source_board_ids IS NOT NULL AND EXISTS (
     SELECT 1 FROM json_each(NEW.source_board_ids) s WHERE NOT EXISTS (
       SELECT 1 FROM whiteboards b WHERE b.id = s.value AND b.project_id = NEW.project_id AND b.surface = 'human'));
END;
CREATE TRIGGER whiteboards_guard_update BEFORE UPDATE ON whiteboards
BEGIN
  SELECT RAISE(ABORT, 'CB409:whiteboard identity and surface are immutable')
   WHERE NEW.id <> OLD.id OR NEW.project_id <> OLD.project_id OR NEW.surface <> OLD.surface
      OR NEW.created_by <> OLD.created_by OR NEW.created_by_kind <> OLD.created_by_kind;
  SELECT RAISE(ABORT, 'CB400:invalid source board: sources must be human boards of the same project')
   WHERE NEW.source_board_ids IS NOT NULL AND EXISTS (
     SELECT 1 FROM json_each(NEW.source_board_ids) s WHERE NOT EXISTS (
       SELECT 1 FROM whiteboards b WHERE b.id = s.value AND b.project_id = NEW.project_id AND b.surface = 'human'));
END;
CREATE TRIGGER whiteboards_seq_init AFTER INSERT ON whiteboards
BEGIN INSERT INTO whiteboard_seq(board_id, seq) VALUES (NEW.id, 0); END;
-- Postgres ran this as a DEFERRED constraint trigger; SQLite checks it per row (every archive is a single-row UPDATE).
CREATE TRIGGER whiteboards_keep_human AFTER UPDATE OF archived ON whiteboards
WHEN NEW.archived = 1 AND NEW.surface = 'human'
  AND NOT EXISTS (SELECT 1 FROM whiteboards WHERE project_id = NEW.project_id AND surface = 'human' AND archived = 0)
BEGIN SELECT RAISE(ABORT, 'CB409:a project must keep at least one non-archived human board'); END;

-- whiteboard_seq: server-assigned, only ever advances (Rust: UPDATE whiteboard_seq SET seq = seq + 1 ... RETURNING seq).
CREATE TRIGGER whiteboard_seq_advance BEFORE UPDATE ON whiteboard_seq
WHEN NEW.board_id <> OLD.board_id OR NEW.seq <> OLD.seq + 1
BEGIN SELECT RAISE(ABORT, 'CB500:board sequence may only advance by one'); END;

-- Elements (007 whiteboard_element_guard). Rust sets seq (after advancing whiteboard_seq), last_editor_* (= author on insert)
-- and last_human_edit_at; these triggers verify the rules the PL/pgSQL function enforced or assigned.
CREATE TRIGGER whiteboard_elements_guard_insert BEFORE INSERT ON whiteboard_elements
BEGIN
  SELECT RAISE(ABORT, 'CB500:element last editor must equal the author on insert')
   WHERE NEW.last_editor_kind <> NEW.author_kind OR NEW.last_editor_id <> NEW.author_id;
  SELECT RAISE(ABORT, 'CB403:agents cannot write human boards')
   WHERE NEW.last_editor_kind = 'agent' AND (SELECT surface FROM whiteboards WHERE id = NEW.board_id) = 'human';
  SELECT RAISE(ABORT, 'CB500:element seq must be the advanced board seq')
   WHERE NEW.seq IS NOT (SELECT seq FROM whiteboard_seq WHERE board_id = NEW.board_id);
END;
CREATE TRIGGER whiteboard_elements_guard_update BEFORE UPDATE ON whiteboard_elements
BEGIN
  SELECT RAISE(ABORT, 'CB409:element identity and creator are immutable')
   WHERE NEW.board_id <> OLD.board_id OR NEW.element_id <> OLD.element_id
      OR NEW.author_kind <> OLD.author_kind OR NEW.author_id <> OLD.author_id;
  SELECT RAISE(ABORT, 'CB403:agents cannot write human boards')
   WHERE NEW.last_editor_kind = 'agent' AND (SELECT surface FROM whiteboards WHERE id = NEW.board_id) = 'human';
  SELECT RAISE(ABORT, 'CB409:element version must increase') WHERE NEW.version <= OLD.version;
  SELECT RAISE(ABORT, 'CB403:agents cannot modify a human-created element')
   WHERE NEW.last_editor_kind = 'agent' AND OLD.author_kind = 'human';
  SELECT RAISE(ABORT, 'CB500:element seq must be the advanced board seq')
   WHERE NEW.seq IS NOT (SELECT seq FROM whiteboard_seq WHERE board_id = NEW.board_id) OR NEW.seq <= OLD.seq;
END;
-- 007 whiteboard_element_log_write.
CREATE TRIGGER whiteboard_elements_log_insert AFTER INSERT ON whiteboard_elements
BEGIN
  INSERT INTO whiteboard_element_log(board_id, element_id, seq, version, editor_kind, editor_id, is_deleted, data)
  VALUES (NEW.board_id, NEW.element_id, NEW.seq, NEW.version, NEW.last_editor_kind, NEW.last_editor_id, NEW.is_deleted, NEW.data);
END;
CREATE TRIGGER whiteboard_elements_log_update AFTER UPDATE ON whiteboard_elements
BEGIN
  INSERT INTO whiteboard_element_log(board_id, element_id, seq, version, editor_kind, editor_id, is_deleted, data)
  VALUES (NEW.board_id, NEW.element_id, NEW.seq, NEW.version, NEW.last_editor_kind, NEW.last_editor_id, NEW.is_deleted, NEW.data);
END;

-- Files (007 whiteboard_file_guard): human-board rule and the 50 MB (52428800 bytes) per-project quota. The writer connection
-- serialises writes (BEGIN IMMEDIATE), which replaces the advisory lock. With INSERT ... ON CONFLICT DO NOTHING a BEFORE trigger
-- still fires for a duplicate, so Rust looks the file up first (board-sync/store.ts:450 already does).
CREATE TRIGGER whiteboard_files_guard BEFORE INSERT ON whiteboard_files
BEGIN
  SELECT RAISE(ABORT, 'CB403:agents cannot write human boards')
   WHERE NEW.author_kind = 'agent' AND (SELECT surface FROM whiteboards WHERE id = NEW.board_id) = 'human';
  SELECT RAISE(ABORT, 'CB413:project upload quota exceeded (50 MB)')
   WHERE (SELECT coalesce(sum(f.byte_size), 0) FROM whiteboard_files f JOIN whiteboards b ON b.id = f.board_id
           WHERE b.project_id = (SELECT project_id FROM whiteboards WHERE id = NEW.board_id)) + NEW.byte_size > 52428800;
END;

-- Journal (020 journal_entry_guard, journal_tags_valid). Rust sets updated_at on every write.
CREATE TRIGGER journal_entries_tags_insert BEFORE INSERT ON journal_entries
WHEN EXISTS (SELECT 1 FROM json_each(NEW.tags) WHERE type <> 'text' OR length(value) NOT BETWEEN 1 AND 40)
BEGIN SELECT RAISE(ABORT, 'CB400:invalid journal tags'); END;
CREATE TRIGGER journal_entries_guard_update BEFORE UPDATE ON journal_entries
BEGIN
  SELECT RAISE(ABORT, 'CB409:journal entry identity, side, author and kind are immutable')
   WHERE NEW.id <> OLD.id OR NEW.project_id <> OLD.project_id OR NEW.journal <> OLD.journal
      OR NEW.author_kind <> OLD.author_kind OR NEW.author_id <> OLD.author_id
      OR NEW.kind <> OLD.kind OR NEW.created_at <> OLD.created_at;
  SELECT RAISE(ABORT, 'CB409:an archived journal entry cannot change') WHERE OLD.archived_at IS NOT NULL;
  SELECT RAISE(ABORT, 'CB400:invalid journal tags')
   WHERE EXISTS (SELECT 1 FROM json_each(NEW.tags) WHERE type <> 'text' OR length(value) NOT BETWEEN 1 AND 40);
END;
