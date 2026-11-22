// Copies one project (graph, boards, owner membership) between two cboard databases (#32).
// One-time cutover: ids are preserved, local human user ids are remapped to one owner, local
// agent grants, tokens, invitations and other members are never copied. A re-run against an
// identical copy is a no-op; a target that differs is reported and never changed.
import { createHash } from "node:crypto";

// Insert order respects the non-deferrable FKs; the graph cycles are deferred to COMMIT.
// `key` orders rows for export and checksums; `scope` filters rows to the project.
const BY_PROJECT = "project_id = $1";
const BY_BOARD = "board_id IN (SELECT id FROM whiteboards WHERE project_id = $1)";
export const TABLES = [
  { name: "projects", scope: "id = $1", key: "id" },
  { name: "project_members", scope: BY_PROJECT, key: "user_id" },
  { name: "graph_sequences", scope: BY_PROJECT, key: "project_id" },
  { name: "graph_contributions", scope: BY_PROJECT, key: "id" },
  { name: "graph_node_heads", scope: BY_PROJECT, key: "id" },
  { name: "graph_nodes", scope: BY_PROJECT, key: "id, revision" },
  { name: "graph_edge_heads", scope: BY_PROJECT, key: "id" },
  { name: "graph_edges", scope: BY_PROJECT, key: "id, revision" },
  { name: "graph_node_provenance", scope: BY_PROJECT, key: "id, revision, ordinal" },
  { name: "graph_edge_provenance", scope: BY_PROJECT, key: "id, revision, ordinal" },
  { name: "graph_identities", scope: BY_PROJECT, key: "namespace, client_key" },
  { name: "graph_node_public", scope: BY_PROJECT, key: "node_id" },
  // Compaction boundary and audit receipts (ADR 0003): the copy must keep the retention gap.
  { name: "graph_code_retention", scope: BY_PROJECT, key: "project_id" },
  { name: "graph_code_compactions", scope: BY_PROJECT, key: "id" },
  // Human boards first: an AI board's source_board_ids must already exist (whiteboards.guard).
  { name: "whiteboards", scope: BY_PROJECT, key: "surface = 'ai', id" },
  { name: "whiteboard_seq", scope: BY_BOARD, key: "board_id" },
  { name: "whiteboard_elements", scope: BY_BOARD, key: "board_id, element_id" },
  { name: "whiteboard_element_log", scope: BY_BOARD, key: "board_id, seq" },
  { name: "whiteboard_files", scope: BY_BOARD, key: "board_id, sha256" },
  { name: "journal_entries", scope: BY_PROJECT, key: "id" },
];

// Insert triggers that would add default boards, start sequences at 0, or rewrite and re-log
// copied elements. Disabled only inside the import transaction, re-enabled before COMMIT.
export const SUSPENDED_TRIGGERS = [
  ["projects", "default_boards"],
  ["whiteboards", "seq_init"],
  ["whiteboard_elements", "guard"],
  ["whiteboard_elements", "log"],
  // Would stamp updated_at with the import time and reject rows of an archived project.
  ["journal_entries", "guard"],
  ["journal_entries", "archived_guard"],
];

const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;
export function assertUuid(value, label) {
  if (typeof value !== "string" || !UUID.test(value)) throw new Error(`${label} must be a UUID`);
  return value;
}

async function columns(client, table) {
  const { rows } = await client.query(
    `SELECT column_name FROM information_schema.columns
      WHERE table_schema = 'public' AND table_name = $1 AND is_generated = 'NEVER'
      ORDER BY ordinal_position`,
    [table],
  );
  if (rows.length === 0) throw new Error(`table ${table} not found`);
  return rows.map((r) => r.column_name);
}

const quote = (name) => `"${String(name).replaceAll('"', '""')}"`;

/** Reads every copied table for the project from one snapshot, as JSON-shaped rows. */
export async function exportProject(client, projectId) {
  assertUuid(projectId, "project id");
  await client.query("BEGIN TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY");
  try {
    await client.query("SET LOCAL TIME ZONE 'UTC'");
    const tables = {};
    for (const spec of TABLES) {
      const cols = (await columns(client, spec.name)).map(quote).join(", ");
      const { rows } = await client.query(
        `SELECT row_to_json(t)::text AS j FROM (
           SELECT ${cols} FROM public.${quote(spec.name)} WHERE ${spec.scope} ORDER BY ${spec.key}
         ) t`,
        [projectId],
      );
      tables[spec.name] = rows.map((r) => JSON.parse(r.j));
    }
    await client.query("COMMIT");
    return { projectId, tables };
  } catch (error) {
    await client.query("ROLLBACK").catch(() => undefined);
    throw error;
  }
}

/**
 * Rewrites local human user ids to `ownerId`. Humans are the project's owner and members; any
 * other id recorded as human is refused. Agent client ids are kept (opaque attribution, no FK).
 * Only the owner's membership is produced; the other local members are dropped.
 */
export function remapProject(exported, ownerId) {
  assertUuid(ownerId, "owner id");
  const t = exported.tables;
  const project = t.projects[0];
  if (!project) throw new Error(`project ${exported.projectId} not found in the source`);
  const humans = new Set([project.owner_id, ...t.project_members.map((m) => m.user_id)]);
  const human = (id, where) => {
    if (!humans.has(id)) throw new Error(`${where}: human id ${id} is not a project member`);
    return ownerId;
  };
  const maybe = (id) => (humans.has(id) ? ownerId : id);
  const rows = (name, fn) => t[name].map((r) => fn({ ...r }));
  const tables = {
    projects: rows("projects", (r) => ({ ...r, owner_id: ownerId })),
    project_members: [
      { project_id: project.id, user_id: ownerId, role: "owner", removed_at: null },
    ],
    graph_sequences: rows("graph_sequences", (r) => r),
    graph_contributions: rows("graph_contributions", (r) => ({
      ...r,
      actor_id: maybe(r.actor_id),
    })),
    graph_node_heads: rows("graph_node_heads", (r) => r),
    graph_nodes: rows("graph_nodes", (r) => ({ ...r, created_by: maybe(r.created_by) })),
    graph_edge_heads: rows("graph_edge_heads", (r) => r),
    graph_edges: rows("graph_edges", (r) => ({ ...r, created_by: maybe(r.created_by) })),
    graph_node_provenance: rows("graph_node_provenance", (r) => r),
    graph_edge_provenance: rows("graph_edge_provenance", (r) => r),
    graph_identities: rows("graph_identities", (r) => r),
    graph_node_public: rows("graph_node_public", (r) => ({ ...r, set_by: maybe(r.set_by) })),
    graph_code_retention: rows("graph_code_retention", (r) => ({
      ...r,
      actor_id: maybe(r.actor_id),
    })),
    graph_code_compactions: rows("graph_code_compactions", (r) => ({
      ...r,
      actor_id: maybe(r.actor_id),
    })),
    whiteboards: rows("whiteboards", (r) =>
      r.created_by_kind === "agent" ? r : { ...r, created_by: human(r.created_by, "whiteboards") },
    ),
    whiteboard_seq: rows("whiteboard_seq", (r) => r),
    whiteboard_elements: rows("whiteboard_elements", (r) => ({
      ...r,
      author_id:
        r.author_kind === "human" ? human(r.author_id, "whiteboard_elements") : r.author_id,
      last_editor_id:
        r.last_editor_kind === "human"
          ? human(r.last_editor_id, "whiteboard_elements")
          : r.last_editor_id,
    })),
    whiteboard_element_log: rows("whiteboard_element_log", (r) =>
      r.editor_kind === "human" ? { ...r, editor_id: human(r.editor_id, "element log") } : r,
    ),
    whiteboard_files: rows("whiteboard_files", (r) =>
      r.author_kind === "human" ? { ...r, created_by: human(r.created_by, "whiteboard_files") } : r,
    ),
    journal_entries: rows("journal_entries", (r) =>
      r.author_kind === "human" ? { ...r, author_id: human(r.author_id, "journal_entries") } : r,
    ),
  };
  const dropped = [...humans].filter((id) => id !== ownerId);
  for (const [name, list] of Object.entries(tables)) {
    const text = JSON.stringify(list);
    const left = dropped.find((id) => text.includes(id));
    if (left) throw new Error(`${name}: local user id ${left} remains after the remap`);
  }
  return { projectId: exported.projectId, tables, droppedUsers: dropped };
}

/**
 * Row count and a digest of the rows, per table. Rows are sorted as JSON text first: the source
 * and target can use different collations (local `C`, Supabase `en_US.UTF-8`), so SQL ORDER BY
 * on text keys returns the same rows in a different order.
 */
export function summarize(data) {
  const out = {};
  for (const { name } of TABLES) {
    const hash = createHash("sha256");
    const lines = data.tables[name].map((row) => JSON.stringify(row)).sort();
    for (const line of lines) hash.update(line).update("\n");
    out[name] = { rows: data.tables[name].length, digest: hash.digest("hex") };
  }
  return out;
}

/** Tables whose count or digest differ. */
export function compareSummaries(expected, actual) {
  const problems = [];
  for (const { name } of TABLES) {
    const want = expected[name];
    const got = actual[name];
    if (want.rows !== got.rows)
      problems.push(`${name}: expected ${want.rows} rows, got ${got.rows}`);
    else if (want.digest !== got.digest) problems.push(`${name}: same count, different content`);
  }
  return problems;
}

export async function projectExists(client, projectId) {
  const { rows } = await client.query("SELECT 1 FROM projects WHERE id = $1", [projectId]);
  return rows.length > 0;
}

const BATCH = 500;

/** Inserts the remapped project in one transaction. The target must not have the project. */
export async function importProject(client, data, ownerId) {
  await client.query("BEGIN");
  try {
    await client.query("SET LOCAL TIME ZONE 'UTC'");
    const owner = await client.query("SELECT 1 FROM users WHERE id = $1", [ownerId]);
    if (owner.rows.length === 0) throw new Error(`owner ${ownerId} is not a user in the target`);
    if (await projectExists(client, data.projectId)) {
      throw new Error(`project ${data.projectId} already exists in the target`);
    }
    for (const [table, trigger] of SUSPENDED_TRIGGERS) {
      await client.query(`ALTER TABLE public.${quote(table)} DISABLE TRIGGER ${quote(trigger)}`);
    }
    for (const { name } of TABLES) {
      const cols = (await columns(client, name)).map(quote).join(", ");
      const list = data.tables[name];
      for (let i = 0; i < list.length; i += BATCH) {
        await client.query(
          `INSERT INTO public.${quote(name)} (${cols})
           SELECT ${cols} FROM json_populate_recordset(NULL::public.${quote(name)}, $1::json)`,
          [JSON.stringify(list.slice(i, i + BATCH))],
        );
      }
    }
    for (const [table, trigger] of SUSPENDED_TRIGGERS) {
      await client.query(`ALTER TABLE public.${quote(table)} ENABLE TRIGGER ${quote(trigger)}`);
    }
    await client.query("COMMIT");
  } catch (error) {
    await client.query("ROLLBACK").catch(() => undefined);
    throw error;
  }
}

/** Facts about the target that must hold after a copy: owner-only access, no local credentials. */
export async function targetLeaks(client, projectId, ownerId) {
  const one = async (sql) => Number((await client.query(sql, [projectId, ownerId])).rows[0].n);
  const problems = [];
  const checks = [
    [
      "project members other than the owner",
      "SELECT count(*) n FROM project_members WHERE project_id = $1 AND user_id <> $2",
    ],
    [
      "agent grants on the project",
      "SELECT count(*) n FROM agent_grants WHERE project_id = $1 AND $2::uuid IS NOT NULL",
    ],
    [
      "access tokens on the project",
      `SELECT count(*) n FROM access_tokens t JOIN agent_grants g ON g.id = t.grant_id
        WHERE g.project_id = $1 AND $2::uuid IS NOT NULL`,
    ],
    [
      "invitations on the project",
      "SELECT count(*) n FROM project_invitations WHERE project_id = $1 AND $2::uuid IS NOT NULL",
    ],
    [
      "disabled triggers",
      `SELECT count(*) n FROM pg_trigger tg JOIN pg_class c ON c.oid = tg.tgrelid
        JOIN pg_namespace ns ON ns.oid = c.relnamespace
        WHERE ns.nspname = 'public' AND NOT tg.tgisinternal AND tg.tgenabled = 'D'
          AND $1::uuid IS NOT NULL AND $2::uuid IS NOT NULL`,
    ],
  ];
  for (const [label, sql] of checks) {
    const n = await one(sql);
    if (n > 0) problems.push(`${label}: ${n}`);
  }
  return problems;
}

/**
 * Copies `projectId` from source to target. Returns what happened; throws on any difference
 * that would need a merge. `dryRun` reads both sides and writes nothing.
 */
export async function copyProject({ source, target, projectId, ownerId, dryRun = false }) {
  const data = remapProject(await exportProject(source, projectId), ownerId);
  const expected = summarize(data);
  if (await projectExists(target, projectId)) {
    const actual = summarize(await exportProject(target, projectId));
    const problems = compareSummaries(expected, actual);
    if (problems.length > 0) {
      throw new Error(
        `project already exists in the target and differs from the source (nothing written): ${problems.join("; ")}`,
      );
    }
    return { outcome: "already-copied", summary: expected, droppedUsers: data.droppedUsers };
  }
  if (dryRun) return { outcome: "would-copy", summary: expected, droppedUsers: data.droppedUsers };
  await importProject(target, data, ownerId);
  return { outcome: "copied", summary: expected, droppedUsers: data.droppedUsers };
}

/** Compares the target to the remapped source and checks for leaked local access. */
export async function verifyCopy({ source, target, projectId, ownerId }) {
  const expected = summarize(remapProject(await exportProject(source, projectId), ownerId));
  if (!(await projectExists(target, projectId)))
    return [`project ${projectId} is not in the target`];
  const actual = summarize(await exportProject(target, projectId));
  return [
    ...compareSummaries(expected, actual),
    ...(await targetLeaks(target, projectId, ownerId)),
  ];
}
