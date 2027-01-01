---
status: accepted
---
# Deleting graph nodes for good

The owner decided on 2026-12-29 that some graph nodes are deleted for good, so that storage use stays
down, and approved the plan as written (#463). It is the design sign-off for the migration, the new
server route and the rules of `cboard clean`, including `--all-retired`.

**Nothing described here is built yet**, except `cboard clean` and `cboard clean --check`, which only
read (#493). This ADR replaces the removed ADR 0003, which covered code history only.

## Why

Every change to a node or relation stores a complete new row, and database triggers block deleting any
of them. So the storage only grows. In November, deleting old code revisions took the hosted database
from 198.5 MB to 48.2 MB (#145). That weekly job was not carried over to SQLite.

## Retire, then delete

| Step | What it does |
|---|---|
| Retire | Hides a node: superseded, merged or withdrawn, with a reason. Can be undone unless merged |
| Delete | Removes it from the database for good. Only a retired node can be deleted |

This is the same order as for projects (ADR 0001). Only agents retire, delete and link nodes. The graph
view in the app stays read-only.

## What is deleted, and when

| What | When |
|---|---|
| Old revisions of code nodes and relations | Automatically. The current revision always stays |
| Code nodes and relations gone from the repo | After 30 days, unless knowledge links to them |
| Old revisions of status and handoff notes, and superseded notes | After 30 days |
| Retired nodes from `cboard docs sync` whose document is gone (text is in Git) | After 30 days |
| Other retired decisions, claims and knowledge | When an agent asks, 30 days after retiring |

Every "after 30 days" row is automatic.

- A node must have been retired for 30 days before it can be deleted by id. `--force` skips the wait.
- The automatic part runs at the end of `cboard sync`, in short transactions so other writes do not wait.
- Deleting removes everything that belongs to the node: revisions, relations, sources, search entries,
  public mark and client key.
- A small record of each run is kept: who, when and how many.
- `graph_changed_since` reports the gap, as it already can through `retentionGap`.

## What blocks a deletion

| Case | Blocks? |
|---|---|
| The node is active | Yes |
| An active node or document page cites it | Yes |
| An active node points to it with a relation such as `depends_on`, `implements` or `amends` | Yes |
| The relation is `supersedes` | No |
| Any relation, for a status or handoff note | No |

When a note is a node's only relation, a new link is suggested first.

## `cboard clean`

The names are a proposal.

| Command | What it does |
|---|---|
| `cboard clean` | Shows what the checks found, what would be deleted and its size. Changes nothing |
| `cboard clean --check <NAME>` | Lists everything one check found |
| `cboard clean --apply` | Deletes the automatic groups now |
| `cboard clean --delete <ID>... --apply` | Deletes these retired nodes. Without `--apply`, only shows them |
| `cboard clean --all-retired --apply` | Deletes all retired nodes, knowledge included |
| `--force`, added to any of these | Skips the 30 days. Still needs `--apply` |

- It works like `cboard sync`: it finds the project through `.cboard.json` and goes through the running
  server, which applies all the rules. It never opens the database itself.
- It has `--format json` for agents, and an exit code that shows failure.
- It never asks a question. `--apply` is the confirmation.
- `--force` skips only the wait. It never deletes an active node, or one that active knowledge still
  cites or points to. The command lists those, so an agent can retire or relink them first.
- `--all-retired` makes a database copy first (`copies.rs`, as before a restore) and prints its name.
  Restoring it brings back every project as it was, not only this graph.
- Deleting a few nodes by id makes no copy, so a secret is not copied again. After deleting a secret,
  the command says that older database copies and exported files may still hold it.
- It only finds and deletes. Retiring and linking stay in `submit_contribution`, where each change has
  a reason and a source.
- There is no MCP tool for deleting. An agent without a shell can still retire nodes.
- The skill tells agents to use `--force` and `--all-retired` only when the owner asks. The server
  cannot check this. The local server has no logins, so a person can run the command too.
- It is described in the `cboard-graph` skill, `graph_guide` and `docs/guides/using-cboard.md`.

## Migration

Today the triggers allow `DELETE` on the graph tables only for a project listed in
`project_delete_guard`. The migration adds a narrower exception for this cleanup. It must not reuse
that table: a project listed there is treated as one being deleted or imported.

The migration goes in its own pull request, with an idempotent migration test: applying it again must
succeed and change nothing.

## Shared projects

Sync adds back every row that is missing locally but present in the shared document
(`cboard-sync/src/doc.rs`). So a deletion has to be shared too, and must hold when an older version or
an offline computer reconnects. **Until deletions can sync, shared projects are skipped.**

## File size and old copies

SQLite reuses freed space, but the file does not get smaller by itself. A plain `VACUUM` is not enough:
it can renumber the scene rows that the search index depends on (see `write_projection` in
`scene_store.rs`), so it would need an index rebuild.

Existing database copies and exported `.cboard` files still hold deleted nodes.

## Product definition

When this is built, change these two sentences in section 4:

- "**History is kept.** A change creates a new revision. Agents withdraw a node by giving a reason; it
  is then hidden by default but stays stored."
- "Code missing from a newer commit is marked superseded, not deleted."

## Rules that stay

- `graph_health` only reports. Knowledge is never retired or linked automatically, and only the groups
  marked automatic above are deleted that way.
- Disagreement is kept: contradicting claims stay separate, joined by `contradicts`.
- The migration, the new server route and any change to what the MCP tools accept or return need design
  sign-off.

## Not chosen

- **An MCP tool for deleting.** `cboard clean` is a command, as `cboard sync` is.
- **Deleting old knowledge automatically.** The reasons behind a decision could be lost by accident.

## To settle when it is built

- The space each group takes. The first step is a read-only report on a copy of a database.
- How deletions sync, so that shared projects can be cleaned.
- The form of the narrower trigger exception.
- Where the record of each run is kept. `graph_code_retention` holds one boundary per project.
- How the file is made smaller, if at all.
- The final command names.
