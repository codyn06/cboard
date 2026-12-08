---
status: accepted
---
# One Loro scene document per project

Notebooks, journal days, canvases, PDF annotations and design frames live in one Loro document
per project: a `LoroTree` of typed nodes (`SceneNodeKind`), `LoroText` for rich text,
and maps for design tokens and backlinks. The document is authoritative. SQLite stores its
snapshot (`project_crdt_state`), an oplog of updates (`project_crdt_oplog`, folded into
the snapshot every 1,000 entries), and projections rebuilt after every write: `scene_nodes`,
`scene_links` and the contentless trigram FTS table `scene_nodes_fts`.

Every write takes the project's lock, applies the change to a fork, commits the oplog entry
and projection in one transaction, and only then replaces the in-memory document. A failed
validation or a storage error leaves both memory and SQLite unchanged.

Migration 3 imports legacy whiteboards and journal entries (Phase A) with a fixed Loro peer
when the project was never shared, so the import is reproducible. Duplicate imports from two
peers collapse by `legacy_id` in the projection. Server start adds legacy rows created later
(Phase B). Legacy tables are kept and never modified.

The agent graph stays separate (D-17). Decision record:
[unified-rust-scene-graph-2026-12-08](../decisions/unified-rust-scene-graph-2026-12-08.md).
