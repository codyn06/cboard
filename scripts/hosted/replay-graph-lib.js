// Replays local graph contributions onto another cboard graph through submit_contribution
// (#33 cutover, decision 01a1b7a2). Each local contribution after a revision becomes one
// contribution with the same id, so a re-run returns the stored receipts instead of applying
// twice. Node and edge ids created by the replay differ on the target: the map from local to
// target ids is rebuilt from the receipts and applied to every later payload (ids in text,
// properties and node provenance included).

const UUID = /[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/g;

/** Reads the local contributions after `after`, in order, with their node and edge rows. */
export async function loadContributions(client, projectId, after) {
  const contributions = await client.query(
    `SELECT id, graph_revision::text AS revision FROM graph_contributions
      WHERE project_id=$1 AND graph_revision>$2 ORDER BY graph_revision`,
    [projectId, after],
  );
  const nodes = await client.query(
    `SELECT n.*, COALESCE((SELECT jsonb_agg(p.locator ORDER BY p.ordinal) FROM graph_node_provenance p
       WHERE p.project_id=n.project_id AND p.id=n.id AND p.revision=n.revision),'[]') AS provenance
       FROM graph_nodes n WHERE n.project_id=$1 AND n.graph_revision>$2 ORDER BY n.id, n.revision`,
    [projectId, after],
  );
  const edges = await client.query(
    `SELECT e.*, COALESCE((SELECT jsonb_agg(p.locator ORDER BY p.ordinal) FROM graph_edge_provenance p
       WHERE p.project_id=e.project_id AND p.id=e.id AND p.revision=e.revision),'[]') AS provenance
       FROM graph_edges e WHERE e.project_id=$1 AND e.graph_revision>$2 ORDER BY e.id, e.revision`,
    [projectId, after],
  );
  // The revision before each revised row, so a payload carries only the fields that changed (as
  // the original did): sending every field can exceed the 200,000-byte contribution limit.
  const previous = async (table, rows) => {
    const revised = rows.filter((r) => r.revision > 1);
    const r = await client.query(
      `SELECT t.* FROM ${table} t JOIN unnest($2::uuid[], $3::int[]) AS p(id, revision)
         ON t.id=p.id AND t.revision=p.revision WHERE t.project_id=$1`,
      [projectId, revised.map((x) => x.id), revised.map((x) => x.revision - 1)],
    );
    const byKey = new Map(r.rows.map((x) => [`${x.id}:${String(x.revision)}`, x]));
    for (const row of revised) {
      row.previous = byKey.get(`${row.id}:${String(row.revision - 1)}`);
      if (!row.previous)
        throw new Error(`${row.id} revision ${String(row.revision - 1)} is missing`);
    }
  };
  await previous("graph_nodes", nodes.rows);
  await previous("graph_edges", edges.rows);
  const result = contributions.rows.map((c) => ({
    id: c.id,
    revision: Number(c.revision),
    nodes: nodes.rows.filter((n) => n.contribution_id === c.id),
    edges: edges.rows.filter((e) => e.contribution_id === c.id),
  }));
  const assigned = result.reduce((n, c) => n + c.nodes.length + c.edges.length, 0);
  if (assigned !== nodes.rows.length + edges.rows.length)
    throw new Error("some graph rows after the revision belong to no loaded contribution");
  return result;
}

/** Replaces every mapped local id inside a JSON-compatible value. */
export function remapIds(value, map) {
  return JSON.parse(JSON.stringify(value).replace(UUID, (id) => map.get(id) ?? id));
}

const optional = (key, value) => (value == null || value === "" ? {} : { [key]: value });
const same = (a, b) => JSON.stringify(a) === JSON.stringify(b);
// Revisions that omit properties or aliases reset them to {} / [] (their schema defaults), so
// those are always sent.
const ALWAYS = new Set(["properties", "aliases"]);
/** The fields of `row` that differ from its previous revision (`column` -> payload key). */
function changed(row, fields) {
  const out = {};
  for (const [key, column] of fields) {
    const value = row[column];
    if (value == null || (!ALWAYS.has(key) && same(value, row.previous[column]))) continue;
    out[key] = value;
  }
  return out;
}
const NODE_FIELDS = [
  ["title", "title"],
  ["body", "body"],
  ["aliases", "aliases"],
  ["properties", "properties"],
  ["derivation", "derivation"],
  ["lifecycle", "lifecycle"],
  ["status", "status"],
  ["reason", "reason"],
  ["mergedInto", "merged_into"],
];
const EDGE_FIELDS = [
  ["type", "type"],
  ["from", "from_id"],
  ["to", "to_id"],
  ["properties", "properties"],
  ["derivation", "derivation"],
  ["lifecycle", "lifecycle"],
  ["reason", "reason"],
];

/**
 * Builds the submit_contribution payload for one local contribution. Returns the payload and the
 * local ids of the nodes and edges it creates, in receipt order.
 */
export function buildPayload(contribution, map) {
  const created = contribution.nodes.filter((n) => n.revision === 1);
  const createdIds = new Set(created.map((n) => n.id));
  const newEdges = contribution.edges.filter((e) => e.revision === 1);
  for (const row of [...created, ...newEdges])
    if (row.lifecycle !== "active")
      throw new Error(`${contribution.id}: ${row.id} was created ${row.lifecycle}`);
  const endpoint = (id) => (createdIds.has(id) ? id : (map.get(id) ?? id));
  const payload = {
    contributionId: contribution.id,
    summary: `Replay of local graph revision ${String(contribution.revision)}.`,
    nodes: created.map((n) => ({
      ref: n.id,
      type: n.type,
      title: n.title,
      body: n.body,
      aliases: n.aliases,
      properties: n.properties,
      derivation: n.derivation,
      namespace: n.namespace,
      provenance: n.provenance,
      ...optional("clientKey", n.client_key),
      ...optional("status", n.status),
    })),
    edges: newEdges.map((e) => ({
      type: e.type,
      from: endpoint(e.from_id),
      to: endpoint(e.to_id),
      properties: e.properties,
      derivation: e.derivation,
      provenance: e.provenance,
    })),
    revisions: contribution.nodes
      .filter((n) => n.revision > 1)
      .map((n) => ({
        nodeId: n.id,
        expectedRevision: n.revision - 1,
        ...changed(n, NODE_FIELDS),
        provenance: n.provenance,
      })),
    edgeRevisions: contribution.edges
      .filter((e) => e.revision > 1)
      .map((e) => ({
        edgeId: e.id,
        expectedRevision: e.revision - 1,
        ...changed(e, EDGE_FIELDS),
        provenance: e.provenance,
      })),
  };
  // Refs of nodes created here are local ids that are not mapped yet, so they stay as they are.
  return {
    payload: remapIds(payload, map),
    createdNodes: created.map((n) => n.id),
    createdEdges: newEdges.map((e) => e.id),
  };
}

/**
 * Replays the contributions in order through `submit(payload)`, which returns a receipt.
 * Returns the id map and per-contribution outcomes. Stops at the first refused contribution.
 */
export async function replay(contributions, submit, { onProgress } = {}) {
  const map = new Map();
  const results = [];
  for (const contribution of contributions) {
    const { payload, createdNodes, createdEdges } = buildPayload(contribution, map);
    const receipt = await submit(payload);
    if (receipt.status !== "applied") {
      const codes = (receipt.conflicts ?? []).map((c) => c.code).join(", ");
      throw new Error(`${contribution.id} was ${String(receipt.status)}: ${codes}`);
    }
    createdNodes.forEach((id, i) => map.set(id, receipt.nodeIds[i]));
    createdEdges.forEach((id, i) => map.set(id, receipt.edgeIds[i]));
    results.push({ id: contribution.id, graphRevision: receipt.graphRevision });
    onProgress?.(results.length, contributions.length);
  }
  return { map, results };
}

/** The fields that must match between the two graphs (not author, time or graph revision). */
export function nodeKey(n) {
  return {
    revision: n.revision,
    type: n.type,
    title: n.title,
    body: n.body,
    status: n.status ?? null,
    aliases: n.aliases,
    properties: n.properties,
    provenance: n.provenance,
    derivation: n.derivation,
    lifecycle: n.lifecycle,
    namespace: n.namespace,
    clientKey: n.clientKey ?? null,
    reason: n.reason ?? null,
    mergedInto: n.mergedInto ?? null,
  };
}

export function edgeKey(e) {
  return {
    revision: e.revision,
    type: e.type,
    from: e.from,
    to: e.to,
    properties: e.properties,
    provenance: e.provenance,
    derivation: e.derivation,
    lifecycle: e.lifecycle,
    reason: e.reason ?? null,
  };
}

function canonical(value) {
  if (Array.isArray(value)) return value.map(canonical);
  if (value && typeof value === "object")
    return Object.fromEntries(
      Object.keys(value)
        .sort()
        .map((k) => [k, canonical(value[k])]),
    );
  return value;
}

/**
 * Compares two full graphs ({nodes, edges} with ids). Local ids are mapped to target ids first.
 * Returns a list of problems (ids only, never content).
 */
export function compareGraphs(local, target, map) {
  const problems = [];
  const check = (kind, localItems, targetItems, key) => {
    const byId = new Map(targetItems.map((t) => [t.id, t]));
    for (const item of localItems) {
      const mapped = remapIds(item, map);
      const other = byId.get(mapped.id);
      if (!other) problems.push(`${kind} ${mapped.id} missing in target`);
      else {
        const a = canonical(key(mapped)),
          b = canonical(key(other));
        const fields = Object.keys(a).filter((f) => JSON.stringify(a[f]) !== JSON.stringify(b[f]));
        if (fields.length) problems.push(`${kind} ${mapped.id} differs in ${fields.join(", ")}`);
      }
      byId.delete(mapped.id);
    }
    for (const id of byId.keys()) problems.push(`${kind} ${id} only in target`);
  };
  check("node", local.nodes, target.nodes, nodeKey);
  check("edge", local.edges, target.edges, edgeKey);
  return problems;
}

/** Reads every node and edge (inactive included) through MCP `call(name, args)`. */
export async function readGraph(call, projectId) {
  const nodes = [];
  for (let cursor; ;) {
    // Small node pages: query_graph also gathers the page's edges and trims the response to its
    // byte budget by re-serializing it, which on a large page blocks a small hosted instance for
    // seconds (its health check then fails). Edges are read separately below.
    const page = await call("query_graph", {
      project_id: projectId,
      include_inactive: true,
      limit: 50,
      ...(cursor ? { cursor } : {}),
    });
    const data = page.data ?? page;
    nodes.push(...data.nodes);
    if (!data.truncated || !data.nextCursor) break;
    cursor = data.nextCursor;
  }
  const edges = [];
  for (let cursor; ;) {
    const page = await call("query_graph_edges", {
      project_id: projectId,
      include_inactive: true,
      limit: 300,
      ...(cursor ? { cursor } : {}),
    });
    const data = page.data ?? page;
    edges.push(...data.edges);
    if (!data.truncated || !data.nextCursor) break;
    cursor = data.nextCursor;
  }
  return { nodes, edges };
}
