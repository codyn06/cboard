#!/usr/bin/env node
/* global Buffer, console, process */
// Exports all cboard projects owned by one user from Postgres (Supabase) into a JSON bundle
// consumable by `cboard db import`. Uses only the already-installed `pg` package.
import { writeFile } from "node:fs/promises";
import pg from "pg";

const { Client } = pg;

const USAGE = `usage:
  DATABASE_URL=postgres://... node scripts/export-owned-projects.mjs --owner-email <email> [--out cboard-export.json]
  DATABASE_URL=postgres://... node scripts/export-owned-projects.mjs --owner-id <uuid> [--out cboard-export.json]`;

const UUID_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

function parseArgs(argv) {
  let ownerEmail = null;
  let ownerId = null;
  let outPath = "cboard-export.json";

  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "-h" || arg === "--help") {
      console.log(USAGE);
      process.exit(0);
    }
    const next = () => {
      i += 1;
      if (i >= argv.length || !argv[i]) {
        throw new Error(`${arg} requires a value`);
      }
      return argv[i];
    };
    if (arg === "--owner-email") {
      ownerEmail = next().trim().toLowerCase();
    } else if (arg.startsWith("--owner-email=")) {
      ownerEmail = arg.slice("--owner-email=".length).trim().toLowerCase();
    } else if (arg === "--owner-id") {
      ownerId = next().trim().toLowerCase();
    } else if (arg.startsWith("--owner-id=")) {
      ownerId = arg.slice("--owner-id=".length).trim().toLowerCase();
    } else if (arg === "--out") {
      outPath = next();
    } else if (arg.startsWith("--out=")) {
      outPath = arg.slice("--out=".length);
    } else {
      throw new Error(`unknown option: ${arg}`);
    }
  }

  if (!ownerEmail && !ownerId) {
    throw new Error("must provide --owner-email or --owner-id");
  }
  if (ownerEmail && ownerId) {
    throw new Error("provide only one of --owner-email or --owner-id");
  }
  if (ownerId && !UUID_RE.test(ownerId)) {
    throw new Error(`invalid UUID for --owner-id: ${ownerId}`);
  }
  return { ownerEmail, ownerId, outPath };
}

function isoMs(value) {
  if (value === null || value === undefined) return null;
  const d = value instanceof Date ? value : new Date(value);
  if (Number.isNaN(d.getTime())) {
    throw new Error(`invalid timestamp value: ${String(value)}`);
  }
  return d.toISOString();
}

function lowerUuid(value) {
  return typeof value === "string" ? value.toLowerCase() : value;
}

function normalizeRow(row, tsFields, uuidFields = [], uuidArrayFields = [], byteaFields = []) {
  const out = { ...row };
  for (const field of tsFields) {
    if (field in out) out[field] = isoMs(out[field]);
  }
  for (const field of uuidFields) {
    if (field in out && out[field] !== null) out[field] = lowerUuid(out[field]);
  }
  for (const field of uuidArrayFields) {
    if (field in out && Array.isArray(out[field])) {
      out[field] = out[field].map(lowerUuid);
    }
  }
  for (const field of byteaFields) {
    if (field in out && out[field] !== null) {
      const buf = Buffer.isBuffer(out[field]) ? out[field] : Buffer.from(out[field]);
      out[field] = buf.toString("base64");
    }
  }
  return out;
}

async function exportProject(client, projectRow, canReadElementLog) {
  const projectId = projectRow.id;
  const project = normalizeRow(projectRow, ["archived_at"], ["id", "owner_id"]);

  const [
    membersRes,
    lifecycleRes,
    sequencesRes,
    contributionsRes,
    nodeHeadsRes,
    edgeHeadsRes,
    nodesRes,
    edgesRes,
    nodeProvRes,
    edgeProvRes,
    identitiesRes,
    nodePublicRes,
    codeRetentionRes,
    whiteboardsRes,
    wbSeqRes,
    wbElementsRes,
    wbElementLogRes,
    wbFilesRes,
    journalRes,
  ] = await Promise.all([
    client.query(
      `SELECT project_id, user_id, role, removed_at
         FROM public.project_members
        WHERE project_id = $1
        ORDER BY user_id`,
      [projectId],
    ),
    client.query(
      `SELECT id, project_id, project_name, action, actor_id, at, old_value, new_value
         FROM public.project_lifecycle_events
        WHERE project_id = $1
        ORDER BY at, id`,
      [projectId],
    ),
    client.query(
      `SELECT project_id, revision
         FROM public.graph_sequences
        WHERE project_id = $1`,
      [projectId],
    ),
    client.query(
      `SELECT project_id, id, actor_id, digest, receipt, graph_revision, applied_by, created_at
         FROM public.graph_contributions
        WHERE project_id = $1
        ORDER BY graph_revision, id`,
      [projectId],
    ),
    client.query(
      `SELECT project_id, id, revision
         FROM public.graph_node_heads
        WHERE project_id = $1
        ORDER BY id`,
      [projectId],
    ),
    client.query(
      `SELECT project_id, id, revision
         FROM public.graph_edge_heads
        WHERE project_id = $1
        ORDER BY id`,
      [projectId],
    ),
    client.query(
      `SELECT project_id, id, revision, type, title, body, aliases, status, namespace,
              client_key, properties, derivation, lifecycle, reason, merged_into,
              created_by, contribution_id, graph_revision, created_at
         FROM public.graph_nodes
        WHERE project_id = $1
        ORDER BY graph_revision, id, revision`,
      [projectId],
    ),
    client.query(
      `SELECT project_id, id, revision, type, from_id, to_id, properties, derivation,
              lifecycle, reason, created_by, contribution_id, graph_revision, created_at
         FROM public.graph_edges
        WHERE project_id = $1
        ORDER BY graph_revision, id, revision`,
      [projectId],
    ),
    client.query(
      `SELECT project_id, id, revision, ordinal, locator
         FROM public.graph_node_provenance
        WHERE project_id = $1
        ORDER BY id, revision, ordinal`,
      [projectId],
    ),
    client.query(
      `SELECT project_id, id, revision, ordinal, locator
         FROM public.graph_edge_provenance
        WHERE project_id = $1
        ORDER BY id, revision, ordinal`,
      [projectId],
    ),
    client.query(
      `SELECT project_id, id, namespace, client_key
         FROM public.graph_identities
        WHERE project_id = $1
        ORDER BY namespace, client_key`,
      [projectId],
    ),
    client.query(
      `SELECT project_id, node_id, set_by_kind, set_by, set_at, graph_revision
         FROM public.graph_node_public
        WHERE project_id = $1
        ORDER BY node_id`,
      [projectId],
    ),
    client.query(
      `SELECT project_id, boundary_revision, node_revisions_removed, edge_revisions_removed,
              compacted_at, actor_id
         FROM public.graph_code_retention
        WHERE project_id = $1`,
      [projectId],
    ),
    // Human boards first so AI boards' source_board_ids reference existing human boards.
    client.query(
      `SELECT id, project_id, surface, name, archived, created_by, created_by_kind,
              source_board_ids, created_at
         FROM public.whiteboards
        WHERE project_id = $1
        ORDER BY (surface = 'ai'), created_at, id`,
      [projectId],
    ),
    client.query(
      `SELECT s.board_id, s.seq
         FROM public.whiteboard_seq s
         JOIN public.whiteboards b ON b.id = s.board_id
        WHERE b.project_id = $1
        ORDER BY s.board_id`,
      [projectId],
    ),
    client.query(
      `SELECT e.board_id, e.element_id, e.version, e.version_nonce, e."index", e.is_deleted,
              e.data, e.author_kind, e.author_id, e.last_editor_kind, e.last_editor_id,
              e.last_human_edit_at, e.derived_from, e.seq
         FROM public.whiteboard_elements e
         JOIN public.whiteboards b ON b.id = e.board_id
        WHERE b.project_id = $1
        ORDER BY e.board_id, e.seq`,
      [projectId],
    ),
    // Runtime DB roles lack SELECT on whiteboard_element_log; cboard db import rebuilds it via SQLite triggers.
    canReadElementLog
      ? client.query(
          `SELECT l.board_id, l.element_id, l.seq, l.version, l.editor_kind, l.editor_id,
                  l.is_deleted, l.data, l.logged_at
             FROM public.whiteboard_element_log l
             JOIN public.whiteboards b ON b.id = l.board_id
            WHERE b.project_id = $1
            ORDER BY l.board_id, l.seq`,
          [projectId],
        )
      : Promise.resolve({ rows: [] }),
    client.query(
      `SELECT f.board_id, f.sha256, f.mime, f.byte_size, f.data, f.created_by,
              f.author_kind, f.created_at
         FROM public.whiteboard_files f
         JOIN public.whiteboards b ON b.id = f.board_id
        WHERE b.project_id = $1
        ORDER BY f.board_id, f.sha256`,
      [projectId],
    ),
    client.query(
      `SELECT id, project_id, journal, author_kind, author_id, kind, title, body_md,
              tags, done_at, archived_at, created_at, updated_at
         FROM public.journal_entries
        WHERE project_id = $1
        ORDER BY created_at, id`,
      [projectId],
    ),
  ]);

  const toNum = (row, fields) => {
    for (const f of fields) {
      if (row[f] !== null && row[f] !== undefined) row[f] = Number(row[f]);
    }
    return row;
  };

  return {
    project,
    project_members: membersRes.rows.map((r) =>
      normalizeRow(r, ["removed_at"], ["project_id", "user_id"]),
    ),
    project_lifecycle_events: lifecycleRes.rows.map((r) =>
      normalizeRow(r, ["at"], ["id", "project_id", "actor_id"]),
    ),
    graph_sequences: sequencesRes.rows.map((r) =>
      toNum(normalizeRow(r, [], ["project_id"]), ["revision"]),
    ),
    graph_contributions: contributionsRes.rows.map((r) =>
      toNum(normalizeRow(r, ["created_at"], ["project_id", "actor_id"]), ["graph_revision"]),
    ),
    graph_node_heads: nodeHeadsRes.rows.map((r) =>
      toNum(normalizeRow(r, [], ["project_id", "id"]), ["revision"]),
    ),
    graph_edge_heads: edgeHeadsRes.rows.map((r) =>
      toNum(normalizeRow(r, [], ["project_id", "id"]), ["revision"]),
    ),
    graph_nodes: nodesRes.rows.map((r) =>
      toNum(normalizeRow(r, ["created_at"], ["project_id", "id", "merged_into", "created_by"]), [
        "revision",
        "graph_revision",
      ]),
    ),
    graph_edges: edgesRes.rows.map((r) =>
      toNum(
        normalizeRow(r, ["created_at"], ["project_id", "id", "from_id", "to_id", "created_by"]),
        ["revision", "graph_revision"],
      ),
    ),
    graph_node_provenance: nodeProvRes.rows.map((r) =>
      toNum(normalizeRow(r, [], ["project_id", "id"]), ["revision", "ordinal"]),
    ),
    graph_edge_provenance: edgeProvRes.rows.map((r) =>
      toNum(normalizeRow(r, [], ["project_id", "id"]), ["revision", "ordinal"]),
    ),
    graph_identities: identitiesRes.rows.map((r) => normalizeRow(r, [], ["project_id", "id"])),
    graph_node_public: nodePublicRes.rows.map((r) =>
      toNum(normalizeRow(r, ["set_at"], ["project_id", "node_id", "set_by"]), ["graph_revision"]),
    ),
    graph_code_retention: codeRetentionRes.rows.map((r) =>
      toNum(normalizeRow(r, ["compacted_at"], ["project_id", "actor_id"]), [
        "boundary_revision",
        "node_revisions_removed",
        "edge_revisions_removed",
      ]),
    ),
    whiteboards: whiteboardsRes.rows.map((r) =>
      normalizeRow(r, ["created_at"], ["id", "project_id", "created_by"], ["source_board_ids"]),
    ),
    whiteboard_seq: wbSeqRes.rows.map((r) => toNum(normalizeRow(r, [], ["board_id"]), ["seq"])),
    whiteboard_elements: wbElementsRes.rows.map((r) =>
      toNum(normalizeRow(r, ["last_human_edit_at"], ["board_id", "author_id", "last_editor_id"]), [
        "version",
        "version_nonce",
        "seq",
      ]),
    ),
    whiteboard_element_log: wbElementLogRes.rows.map((r) =>
      toNum(normalizeRow(r, ["logged_at"], ["board_id", "editor_id"]), ["seq", "version"]),
    ),
    whiteboard_files: wbFilesRes.rows.map((r) =>
      toNum(normalizeRow(r, ["created_at"], ["board_id", "created_by"], [], ["data"]), [
        "byte_size",
      ]),
    ),
    journal_entries: journalRes.rows.map((r) =>
      normalizeRow(
        r,
        ["done_at", "archived_at", "created_at", "updated_at"],
        ["id", "project_id", "author_id"],
      ),
    ),
  };
}

async function main() {
  const { ownerEmail, ownerId, outPath } = parseArgs(process.argv.slice(2));
  const databaseUrl = process.env.DATABASE_URL;
  if (!databaseUrl) {
    throw new Error("DATABASE_URL environment variable is required");
  }

  const client = new Client({ connectionString: databaseUrl });
  await client.connect();
  try {
    await client.query("BEGIN TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY");
    await client.query("SET LOCAL TIME ZONE 'UTC'");

    const userRes = ownerEmail
      ? await client.query(
          `SELECT id, email, display_name, created_at FROM public.users WHERE lower(email) = $1`,
          [ownerEmail],
        )
      : await client.query(
          `SELECT id, email, display_name, created_at FROM public.users WHERE id = $1`,
          [ownerId],
        );

    if (userRes.rows.length === 0) {
      throw new Error(
        ownerEmail ? `no user found with email ${ownerEmail}` : `no user found with id ${ownerId}`,
      );
    }

    const owner = normalizeRow(userRes.rows[0], ["created_at"], ["id"]);

    const projectsRes = await client.query(
      `SELECT id, title, visibility, owner_id, archived_at, archived_visibility
         FROM public.projects
        WHERE owner_id = $1
        ORDER BY id`,
      [owner.id],
    );

    const logPrivRes = await client.query(
      `SELECT has_table_privilege('public.whiteboard_element_log', 'SELECT') AS allowed`,
    );
    const canReadElementLog = Boolean(logPrivRes.rows[0]?.allowed);

    const projects = [];
    for (const row of projectsRes.rows) {
      projects.push(await exportProject(client, row, canReadElementLog));
    }

    await client.query("COMMIT");

    const bundle = {
      format_version: 1,
      exported_at: new Date().toISOString(),
      owner,
      projects,
    };

    await writeFile(outPath, `${JSON.stringify(bundle, null, 2)}\n`, "utf8");

    const totals = {
      users: 1,
      projects: projects.length,
    };
    const keys = [
      "project_members",
      "project_lifecycle_events",
      "graph_sequences",
      "graph_contributions",
      "graph_node_heads",
      "graph_edge_heads",
      "graph_nodes",
      "graph_edges",
      "graph_node_provenance",
      "graph_edge_provenance",
      "graph_identities",
      "graph_node_public",
      "graph_code_retention",
      "whiteboards",
      "whiteboard_seq",
      "whiteboard_elements",
      "whiteboard_element_log",
      "whiteboard_files",
      "journal_entries",
    ];
    for (const k of keys) {
      totals[k] = projects.reduce((sum, p) => sum + p[k].length, 0);
    }

    console.log(
      `Exported ${projects.length} project(s) for ${owner.email ?? owner.id} -> ${outPath}`,
    );
    for (const [table, count] of Object.entries(totals)) {
      console.log(`  ${table.padEnd(26)} ${count}`);
    }
  } catch (err) {
    try {
      await client.query("ROLLBACK");
    } catch {
      // Ignore rollback errors after connection failures.
    }
    throw err;
  } finally {
    await client.end();
  }
}

main().catch((err) => {
  console.error(
    `export-owned-projects failed: ${err instanceof Error ? err.message : String(err)}`,
  );
  process.exit(1);
});
