---
status: accepted
---
# A project as one `.cboard` file

One project is exported to one file that a person can keep, move to another computer and import
years later (#422). Every later version of cboard must keep reading every earlier format version.
`crates/cboard-server/tests/fixtures/project-v1.cboard` is a version 1 file; its test must keep
passing, and the fixture is never made again.

The file is a normal zip (stored or deflated) and is not encrypted. Text in it is UTF-8 JSON.

## Entries

| Entry | What it holds |
|---|---|
| `manifest.json` | `{"format":"cboard-project","version":1,"app":"0.6.0","exported_at":"…","project":{"id":"…","title":"…"}}` |
| `scene/scene.loro` | the scene: a Loro snapshot with full history. This is what import reads |
| `scene/nodes.jsonl` | the same scene as readable rows. Not read back |
| `graph/*.jsonl` | `sequences`, `contributions`, `node_heads`, `nodes`, `edge_heads`, `edges`, `node_provenance`, `edge_provenance`, `identities`, `public`, `retention` |
| `history/events.jsonl` | lifecycle events of the project |
| `boards/boards.jsonl`, `elements.jsonl`, `files.jsonl` | older whiteboards |
| `journal/entries.jsonl` | older journals |
| `assets/index.jsonl` | one row per stored file: `sha256`, `mime`, `asset_kind`, `byte_size`, `author_kind`, `created_at` |
| `assets/<sha256>.<ext>` | the files: `png`, `jpg`, `webp`, `gif`, `svg`, `pdf`, `woff2`, `woff`, `ttf`, `otf` |

Each `.jsonl` entry holds one JSON object a line, one line a database row. The columns are listed in
`crates/cboard-server/src/archive/mod.rs`, for writing and reading alike. JSON columns are written as
JSON, not as strings. A field the reader does not know is ignored; a column the line lacks takes the
database's default.

## Versions

A new field or entry that an older cboard may ignore does not change `version`. Anything an older
cboard would read wrongly does. A higher version than the reader knows is refused: "this file was
made by a newer cboard".

## What is left out

- Access tokens, grants, clients, relay rooms and share tokens, members, users' names and email
  addresses, and the folders bound to the project.
- Ids of people and agents. A column that names one is not written, except that the agent on this
  computer (the same id everywhere) is written as `"agent"`. Ids inside JSON and scene values become
  `"owner"`. Import gives all of them to the importer. Names typed as text, such as who applied a
  contribution, are kept.
- Deleted content of the scene, deleted whiteboard elements and the element log.

Deleted content needs care: a Loro snapshot, shallow or not, keeps deleted nodes with their text, and
a shallow one cannot be sent to a relay joiner. So export redacts the whole history with
`loro::json::redact` and writes the values that are still alive again. The result has full history
and can be shared. Map keys survive redaction.

Still in the file: every stored file of the project, also those no longer used, and the text that
older whiteboard and journal rows hold, also if the scene copy was deleted later.

## Import

- The project belongs to the importer and starts private and not archived.
- A project id that is taken gets a new id, and so does each taken board, journal entry and event
  id, with the references to them. Import never merges into or overwrites a project.
- The scene gets a new random peer id. Read and search copies are rebuilt, not read from the file.
- The rows are written in many short transactions, so that a large import does not keep other writes
  waiting. Until the last one, the project has no members and is listed in `project_delete_guard`:
  nobody can see it, and the next import or start of the server deletes what an interrupted import
  left. Every trigger and check of the database is on; the references between rows are checked
  before the last transaction.

A file is treated as written by a stranger. No entry name is used as a path. Sizes and counts are
bounded by what is actually read, not by what the zip says: 200,000 entries, 64 KB manifest, 8 MB a
line, 2 GB of text, 5 million rows a table, 128 MB scene, 50 MB a file, 7 GB of files. History events
can never be deleted from a database, so there are at most 10,000 of them, in 4 MB. A stored file must
match its hash and size and start as its declared type does; a picture too large to show is kept, as
shared projects can hold one. A scene that is damaged, shallow, not a scene or nested too deeply is
refused. An export keeps to the same limits and fails rather than writing a file that cannot be
imported.
