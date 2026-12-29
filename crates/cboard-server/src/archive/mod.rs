//! One project as one `.cboard` file: a zip of JSON lines, the scene and the files
//! (docs/adr/0005-project-export-file.md).

mod export;
mod import;

pub use export::export_project;
pub use import::{import_project, Imported};

use cboard_core::error::DbCode;
use cboard_storage::DbError;

pub const FORMAT: &str = "cboard-project";
pub const VERSION: i64 = 1;
pub const EXTENSION: &str = "cboard";
/// Largest file that is read.
pub const MAX_FILE: u64 = 8 << 30;

// An export keeps to these too: a file that cannot be imported is no backup.
const MAX_ENTRIES: u64 = 200_000;
const MAX_LINE: u64 = 8 << 20;
/// All the JSON lines together, unpacked.
const MAX_TEXT: u64 = 2 << 30;
const MAX_ROWS: u64 = 5_000_000;
/// The database never deletes an event, not even with its project.
const MAX_EVENTS: u64 = 10_000;
const MAX_EVENT_TEXT: u64 = 4 << 20;
const MAX_SCENE: u64 = 128 << 20;
const MAX_ASSET: u64 = 50 << 20;
const MAX_ASSETS: u64 = 7 << 30;
const MAX_TREE_DEPTH: i64 = 256;
const MAX_VALUE_DEPTH: usize = 64;

/// Most rows and most bytes of a table's lines.
fn limits(table: &Table) -> (u64, u64) {
    if std::ptr::eq(table, &EVENTS) {
        (MAX_EVENTS, MAX_EVENT_TEXT)
    } else {
        (MAX_ROWS, MAX_TEXT)
    }
}

/// Stands for every person or agent who wrote something. On import it is the importer.
const OWNER: &str = "owner";
/// Stands for the agent on this computer, which has the same id everywhere.
const AGENT: &str = "agent";

#[derive(Debug)]
pub enum ArchiveError {
    /// The file is not one this cboard can import; the text says why.
    Refused(String),
    /// The project could not be imported from the file that would be made; the text says why.
    NotExported(String),
    NewerVersion,
    TooManyProjects,
    NotFound,
    Internal(String),
}

impl std::error::Error for ArchiveError {}

impl std::fmt::Display for ArchiveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused(why) => f.write_str(why),
            Self::NotExported(why) => write!(f, "this project cannot be exported: {why}"),
            Self::NewerVersion => f.write_str("this file was made by a newer cboard"),
            Self::TooManyProjects => write!(
                f,
                "you can own at most {} projects",
                cboard_storage::projects::MAX_OWNED_PROJECTS
            ),
            Self::NotFound => f.write_str("project not found"),
            Self::Internal(why) => f.write_str(why),
        }
    }
}

fn internal(e: impl std::fmt::Display) -> ArchiveError {
    ArchiveError::Internal(e.to_string())
}

/// Also the errors of a commit, where the deferred foreign keys are checked.
impl From<rusqlite::Error> for ArchiveError {
    fn from(e: rusqlite::Error) -> Self {
        import::database(e)
    }
}

impl From<DbError> for ArchiveError {
    fn from(e: DbError) -> Self {
        match e {
            // Rows of the file that refer to nothing.
            DbError::Coded {
                code: DbCode::BadInput,
                message,
            } => Self::Refused(format!("the file is damaged: {message}")),
            e => internal(e),
        }
    }
}

impl From<std::io::Error> for ArchiveError {
    fn from(e: std::io::Error) -> Self {
        internal(e)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Text,
    Int,
    /// Stored as JSON text, written into the line as JSON.
    Json,
    Time,
}

/// A table of the file. Its columns are listed here for both sides, so a column that is added to
/// the database is not exported until it is listed.
struct Table {
    file: &'static str,
    table: &'static str,
    columns: &'static [(&'static str, Kind)],
    /// Columns naming a person or agent. Only the local agent is written; all others are the
    /// importer on import.
    actors: &'static [&'static str],
    /// Which rows are the project's (`?1`), and their order.
    rows: &'static str,
}

use Kind::{Int, Json, Text, Time};

const OF_PROJECT: &str = "project_id = ?1";

macro_rules! table {
    ($file:literal, $table:literal, $actors:expr, $rows:expr, [$($column:literal $kind:ident),+]) => {
        Table {
            file: $file,
            table: $table,
            columns: &[$(($column, $kind)),+],
            actors: &$actors,
            rows: $rows,
        }
    };
}

static SEQUENCES: Table = table!("graph/sequences.jsonl", "graph_sequences", [], OF_PROJECT,
    ["revision" Int]);
static CONTRIBUTIONS: Table = table!("graph/contributions.jsonl", "graph_contributions",
    ["actor_id"], "project_id = ?1 ORDER BY graph_revision, id",
    ["id" Text, "digest" Text, "receipt" Json, "graph_revision" Int, "applied_by" Text,
     "created_at" Time]);
static NODE_HEADS: Table = table!("graph/node_heads.jsonl", "graph_node_heads", [],
    "project_id = ?1 ORDER BY id", ["id" Text, "revision" Int]);
static NODES: Table = table!("graph/nodes.jsonl", "graph_nodes", ["created_by"],
    "project_id = ?1 ORDER BY row_id",
    ["id" Text, "revision" Int, "type" Text, "title" Text, "body" Text, "aliases" Json,
     "status" Text, "namespace" Text, "client_key" Text, "properties" Json, "derivation" Text,
     "lifecycle" Text, "reason" Text, "merged_into" Text, "contribution_id" Text,
     "graph_revision" Int, "created_at" Time]);
static EDGE_HEADS: Table = table!("graph/edge_heads.jsonl", "graph_edge_heads", [],
    "project_id = ?1 ORDER BY id", ["id" Text, "revision" Int]);
static EDGES: Table = table!("graph/edges.jsonl", "graph_edges", ["created_by"],
    "project_id = ?1 ORDER BY id, revision",
    ["id" Text, "revision" Int, "type" Text, "from_id" Text, "to_id" Text, "properties" Json,
     "derivation" Text, "lifecycle" Text, "reason" Text, "contribution_id" Text,
     "graph_revision" Int, "created_at" Time]);
static NODE_PROVENANCE: Table = table!("graph/node_provenance.jsonl", "graph_node_provenance", [],
    "project_id = ?1 ORDER BY id, revision, ordinal",
    ["id" Text, "revision" Int, "ordinal" Int, "locator" Json]);
static EDGE_PROVENANCE: Table = table!("graph/edge_provenance.jsonl", "graph_edge_provenance", [],
    "project_id = ?1 ORDER BY id, revision, ordinal",
    ["id" Text, "revision" Int, "ordinal" Int, "locator" Json]);
static IDENTITIES: Table = table!("graph/identities.jsonl", "graph_identities", [],
    "project_id = ?1 ORDER BY namespace, client_key",
    ["id" Text, "namespace" Text, "client_key" Text]);
static PUBLIC: Table = table!("graph/public.jsonl", "graph_node_public", ["set_by"],
    "project_id = ?1 ORDER BY node_id",
    ["node_id" Text, "set_by_kind" Text, "set_at" Time, "graph_revision" Int]);
static RETENTION: Table = table!("graph/retention.jsonl", "graph_code_retention", ["actor_id"],
    OF_PROJECT,
    ["boundary_revision" Int, "node_revisions_removed" Int, "edge_revisions_removed" Int,
     "compacted_at" Time]);
static EVENTS: Table = table!("history/events.jsonl", "project_lifecycle_events", ["actor_id"],
    "project_id = ?1 ORDER BY at, id",
    ["id" Text, "project_name" Text, "action" Text, "at" Time, "old_value" Text,
     "new_value" Text]);
static BOARDS: Table = table!("boards/boards.jsonl", "whiteboards", ["created_by"],
    "project_id = ?1 ORDER BY surface = 'ai', created_at, id",
    ["id" Text, "surface" Text, "name" Text, "archived" Int, "created_by_kind" Text,
     "source_board_ids" Json, "created_at" Time]);
// Deleted elements and the element log hold deleted text, so neither is exported.
static ELEMENTS: Table = table!("boards/elements.jsonl", "whiteboard_elements",
    ["author_id", "last_editor_id"],
    "is_deleted = 0 AND board_id IN (SELECT id FROM whiteboards WHERE project_id = ?1)
     ORDER BY board_id, seq",
    ["board_id" Text, "element_id" Text, "version" Int, "version_nonce" Int, "index" Text,
     "data" Json, "author_kind" Text, "last_editor_kind" Text, "last_human_edit_at" Time,
     "derived_from" Json]);
static BOARD_FILES: Table = table!("boards/files.jsonl", "whiteboard_files", ["created_by"],
    "board_id IN (SELECT id FROM whiteboards WHERE project_id = ?1) ORDER BY board_id, sha256",
    ["board_id" Text, "sha256" Text, "mime" Text, "byte_size" Int, "author_kind" Text,
     "created_at" Time]);
static JOURNAL: Table = table!("journal/entries.jsonl", "journal_entries", ["author_id"],
    "project_id = ?1 ORDER BY created_at, id",
    ["id" Text, "journal" Text, "author_kind" Text, "kind" Text, "title" Text, "body_md" Text,
     "tags" Json, "done_at" Time, "archived_at" Time, "created_at" Time, "updated_at" Time]);
static ASSETS: Table = table!("assets/index.jsonl", "project_assets", ["created_by"],
    "project_id = ?1 ORDER BY sha256",
    ["sha256" Text, "mime" Text, "asset_kind" Text, "byte_size" Int, "author_kind" Text,
     "created_at" Time]);

static TABLES: [&Table; 17] = [
    &SEQUENCES,
    &CONTRIBUTIONS,
    &NODE_HEADS,
    &NODES,
    &EDGE_HEADS,
    &EDGES,
    &NODE_PROVENANCE,
    &EDGE_PROVENANCE,
    &IDENTITIES,
    &PUBLIC,
    &RETENTION,
    &EVENTS,
    &BOARDS,
    &ELEMENTS,
    &ASSETS,
    &BOARD_FILES,
    &JOURNAL,
];

const MANIFEST: &str = "manifest.json";
const SCENE: &str = "scene/scene.loro";
const SCENE_NODES: &str = "scene/nodes.jsonl";

const MIMES: [(&str, &str); 10] = [
    ("image/png", "png"),
    ("image/jpeg", "jpg"),
    ("image/webp", "webp"),
    ("image/gif", "gif"),
    ("image/svg+xml", "svg"),
    ("application/pdf", "pdf"),
    ("font/woff2", "woff2"),
    ("font/woff", "woff"),
    ("font/ttf", "ttf"),
    ("font/otf", "otf"),
];

fn asset_name(sha256: &str, mime: &str) -> Option<String> {
    let (_, extension) = MIMES.iter().find(|(m, _)| *m == mime)?;
    Some(format!("assets/{sha256}.{extension}"))
}

/// Replaces every string that is a key of `map` in a JSON value.
fn replace_strings(value: &mut serde_json::Value, map: &std::collections::HashMap<String, String>) {
    use serde_json::Value;
    match value {
        Value::String(s) => {
            if let Some(new) = map.get(s.as_str()) {
                s.clone_from(new);
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|v| replace_strings(v, map)),
        Value::Object(items) => items.values_mut().for_each(|v| replace_strings(v, map)),
        _ => {}
    }
}
