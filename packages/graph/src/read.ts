import type pg from "pg";
import type { AccessService } from "@cboard/access";
import { pgCode } from "@cboard/postgres";
import { GraphError } from "./types.js";
import type { GraphQuery, GraphResult, GraphNode, GraphEdge } from "./types.js";
import { nodeFrom, edgeFrom, safeInteger, type Row } from "./rows.js";
import {
  graphVisibility,
  graphVisibilityIds,
  NODE_COLUMNS,
  visible,
  visibleNoDocs,
} from "./visibility.js";

/** Reads leave the documents layer out unless the caller names it in `layers`. */
const baseFor = (layers?: string[]) => (layers?.includes("documents") ? visible : visibleNoDocs);
// n checks both endpoints independently. History reads also need endpoints of earlier revisions.
// = ANY(ARRAY(...)) is an index condition. Any IN (subquery) here, including a (id, revision)
// match against graph_node_heads, sits inside OR and forces a scan of every node revision
// (hosted: 6,405 buffers, cold reads past the 3 s timeout).
const edgeCandidates = (
  filter: string,
  nodes = "false",
  headsOnly = true,
) => `(${nodes}) OR g.id = ANY(ARRAY(
  SELECT unnest(ARRAY[candidate.from_id,candidate.to_id]) FROM graph_edges candidate
  ${headsOnly ? "JOIN graph_edge_heads head USING(project_id,id,revision)" : ""}
  WHERE candidate.project_id=$1 AND (${filter.replaceAll(/\bg\./g, "candidate.")})))`;
const edgeBase = (documents: boolean, filter: string, nodes = "false") =>
  graphVisibility(documents, filter, edgeCandidates(filter, nodes));
import {
  loadDocuments,
  documentTreeOf,
  documentPageOf,
  type DocumentTree,
  type DocumentPageRead,
  type LoadedDocument,
} from "./documents-read.js";
export type GraphPrincipal =
  | { kind: "anonymous" }
  | { kind: "human"; id: string }
  | {
      kind: "agent";
      id: string;
      userId: string;
      tokenId: string;
      grantId: string;
      scopes: string[];
    };
const uuid = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
function id(value: string): string {
  if (!uuid.test(value)) throw new GraphError(400, "invalid_id", "Expected UUID");
  return value;
}
/**
 * The any-word fallback for a text search: `any` ORs the words of the positive terms, `not`
 * holds the words of `-negated` terms (excluded from fallback matches). Quotes and operators are
 * dropped, and the bare words `or`/`and` are ignored so they cannot act as operators. Either
 * part is null when empty. The result is passed as a bound parameter to websearch_to_tsquery.
 */
export function looseQuery(text: string): { any: string | null; not: string | null } {
  const words = (term: string) =>
    term.split(/[^\p{L}\p{N}]+/u).filter((w) => w && !["or", "and"].includes(w.toLowerCase()));
  const pos: string[] = [];
  const neg: string[] = [];
  for (const term of text.match(/-?"[^"]*"?|\S+/g) ?? []) {
    if (term.startsWith("-") && term.length > 1) neg.push(...words(term.slice(1)));
    else pos.push(...words(term));
  }
  return {
    any: pos.length ? pos.join(" or ") : null,
    not: neg.length ? neg.join(" or ") : null,
  };
}
function bound(value: number, min: number, max: number): number {
  if (!Number.isInteger(value) || value < min || value > max)
    throw new GraphError(400, "invalid_bound", `Expected integer ${String(min)}..${String(max)}`);
  return value;
}
const bytes = (v: unknown) => Buffer.byteLength(JSON.stringify(v), "utf8");
/**
 * Serialized size of a result while its lists are trimmed to the byte budget (#60). Each list item
 * is measured once; the result's size is then the size of its other fields plus each list's items
 * and separating commas, exactly what `bytes(result)` would return. Re-serializing the whole
 * result per dropped item instead made one large read block a small server for seconds.
 */
function budgetMeter<R extends object>(lists: (keyof R & string)[]) {
  const sizes = new WeakMap<object, number>();
  const itemBytes = (item: object) => {
    let size = sizes.get(item);
    if (size === undefined) {
      size = bytes(item);
      sizes.set(item, size);
    }
    return size;
  };
  return (result: R): number => {
    const rest = { ...result } as Record<string, unknown>;
    let total = 0;
    for (const key of lists) {
      const items = result[key] as unknown as object[];
      rest[key] = [];
      for (const item of items) total += itemBytes(item);
      total += Math.max(items.length - 1, 0);
    }
    return total + bytes(rest);
  };
}
// Edge reads page head ids first (#228): candidates per page and the most pages scanned per read.
const EDGE_PAGE_SIZE = 300;
const EDGE_PAGE_ROUNDS = 10;
const ACTIVITY_ID_CAP = 25;
const ACTIVITY_BATCH_SIZE = 20;
type Session = { c: pg.PoolClient; args: unknown[]; revision: number };
export class GraphReader {
  constructor(
    private readonly pool: pg.Pool,
    private readonly access: AccessService,
  ) {}
  private async read<T>(
    principal: GraphPrincipal,
    projectId: string,
    inactive: boolean,
    fn: (s: Session) => Promise<T>,
  ): Promise<T> {
    id(projectId);
    const readStart = performance.now();
    const c = await this.pool.connect();
    const connectMs = performance.now() - readStart;
    let step = "begin";
    let statementStart = performance.now();
    let queries = 0;
    let readerQueries = false;
    // Keep instrumentation on a read-local wrapper, never on the pooled client.
    const client = Object.create(c) as pg.PoolClient;
    client.query = new Proxy(c.query.bind(c), {
      apply(target, _receiver, args: unknown[]) {
        if (readerQueries && typeof args[0] === "string") {
          const sql = args[0].replace(/\s+/g, " ").trim();
          step = sql.length <= 120 ? sql : `${sql.slice(0, 40)}...${sql.slice(-80)}`;
        }
        statementStart = performance.now();
        queries++;
        return Reflect.apply(target, c, args) as unknown;
      },
    });
    let discard = false;
    try {
      await client.query<Row>("BEGIN TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY");
      step = "statement_timeout";
      await client.query<Row>("SET LOCAL statement_timeout='3000ms'");
      step = "authorize";
      const access = await this.access.authorize(principal, projectId, "graph.read", client);
      if (inactive && !access.readContext)
        throw new GraphError(403, "forbidden", "Inactive graph requires project membership");
      step = "head";
      const head = await client.query<Row>(
        "SELECT revision FROM graph_sequences WHERE project_id=$1",
        [projectId],
      );
      readerQueries = true;
      const result = await fn({
        c: client,
        args: [projectId, access.readContext, inactive],
        revision: safeInteger(head.rows[0]?.revision ?? 0),
      });
      await client.query<Row>("COMMIT");
      return result;
    } catch (error) {
      const statementMs = performance.now() - statementStart;
      const readMs = performance.now() - readStart;
      // A failed ROLLBACK leaves the session mid-transaction: destroy it, never pool it.
      discard = await c.query<Row>("ROLLBACK").then(
        () => false,
        () => true,
      );
      if (pgCode(error) === "57014") {
        console.warn(
          JSON.stringify({
            component: "graph",
            event: "read_timeout",
            step,
            statementMs,
            readMs,
            connectMs,
            queries,
            pool: {
              total: this.pool.totalCount,
              idle: this.pool.idleCount,
              waiting: this.pool.waitingCount,
            },
          }),
        );
        throw new GraphError(503, "TIMEOUT", "Graph read timed out. Retry the request.");
      }
      throw error;
    } finally {
      c.release(discard);
    }
  }
  private async edges(
    s: Session,
    ids: string[],
    relations?: string[],
    direction = "both",
    frontier?: string[],
    incident = false,
    includeDocuments = true,
  ): Promise<GraphEdge[]> {
    if (!ids.length) return [];
    const endpoints = incident ? "OR" : "AND";
    const r = await s.c.query<Row>(
      edgeBase(
        includeDocuments,
        `(g.from_id=ANY($4::uuid[]) ${endpoints} g.to_id=ANY($4::uuid[]))
         AND ($5::text[] IS NULL OR g.type=ANY($5))
         AND ($6::uuid[] IS NULL OR ($7<>'in' AND g.from_id=ANY($6)) OR ($7<>'out' AND g.to_id=ANY($6)))`,
      ) + "SELECT * FROM e ORDER BY id LIMIT 601",
      [...s.args, ids, relations ?? null, frontier ?? null, direction],
    );
    return r.rows.map((r) => edgeFrom(r, r.provenance));
  }
  private async query(s: Session, q: GraphQuery): Promise<GraphResult> {
    const limit = bound(q.limit ?? 100, 1, 300),
      depth = bound(q.depth ?? 0, 0, 2);
    if (q.cursor) id(q.cursor);
    if (q.nodeId) id(q.nodeId);
    // Head delta for incremental readers (#145): plain listings only, not ranked search or traversal.
    const since = q.since === undefined ? null : bound(q.since, 0, Number.MAX_SAFE_INTEGER);
    if (since !== null && (q.text || depth > 0))
      throw new GraphError(400, "invalid_since", "since cannot combine with text or depth");
    if (q.direction && !["in", "out", "both"].includes(q.direction))
      throw new GraphError(400, "invalid_direction", "Invalid direction");
    if (q.text && q.text.length > 1000)
      throw new GraphError(400, "invalid_search", "Search too long");
    const neighbourhood = depth > 0;
    // Traversal needs intermediate nodes outside the seed filters; plain reads do not.
    const base = neighbourhood
      ? baseFor(q.layers)
      : graphVisibility(
          q.layers?.includes("documents") ?? false,
          "true",
          `($5::text[] IS NULL OR g.type=ANY($5))
           AND ($6::text[] IS NULL OR g.type IN (SELECT type FROM graph_node_types WHERE layer=ANY($6)))
           AND ($7::text[] IS NULL OR g.status=ANY($7)) AND ($8::text[] IS NULL OR g.derivation=ANY($8))
           AND ($9::text IS NULL OR g.client_key=$9) AND ($10::text IS NULL OR g.namespace=$10)
           AND ($11::uuid IS NULL OR g.id=$11)
           ${q.text ? "" : "AND ($12::uuid IS NULL OR g.id>$12) AND ($14::bigint IS NULL OR g.graph_revision>$14)"}`,
        );
    const traversal = neighbourhood
      ? base.replace(/^WITH /, "WITH RECURSIVE ") +
        `, seed_candidates AS (
      SELECT id FROM n WHERE ($11::uuid IS NOT NULL AND id=$11) OR ($11 IS NULL AND
      ($4::text IS NULL OR search @@ websearch_to_tsquery('english',$4) OR lower(title) % lower($4) OR strpos(lower(title||' '||body),lower($4))>0)
      AND ($5::text[] IS NULL OR type=ANY($5)) AND ($6::text[] IS NULL OR layer=ANY($6))
      AND ($7::text[] IS NULL OR status=ANY($7)) AND ($8::text[] IS NULL OR derivation=ANY($8))
      AND ($9::text IS NULL OR client_key=$9) AND ($10::text IS NULL OR namespace=$10)) ORDER BY id LIMIT 101
      ), seeds AS (SELECT id FROM seed_candidates ORDER BY id LIMIT 100),walk(id,depth) AS (
      SELECT id,0 FROM seeds UNION
      SELECT CASE WHEN e.from_id=w.id THEN e.to_id ELSE e.from_id END,w.depth+1
      FROM walk w JOIN e ON (($15<>'in' AND e.from_id=w.id) OR ($15<>'out' AND e.to_id=w.id))
      WHERE w.depth<$14 AND ($16::text[] IS NULL OR e.type=ANY($16))
    ) `
      : base;
    const ranked = !!q.text && !neighbourhood;
    const strictMatch =
      "(search @@ websearch_to_tsquery('english',$4) OR lower(title) % lower($4) OR strpos(lower(title||' '||body),lower($4))>0)";
    const filters = `($5::text[] IS NULL OR type=ANY($5)) AND ($6::text[] IS NULL OR layer=ANY($6))
      AND ($7::text[] IS NULL OR status=ANY($7)) AND ($8::text[] IS NULL OR derivation=ANY($8))
      AND ($9::text IS NULL OR client_key=$9) AND ($10::text IS NULL OR namespace=$10) AND ($11::uuid IS NULL OR id=$11)`;
    // Ranked text search: all-word/title/substring matches first (tier 0), any-word matches
    // (tier 1) only when fewer than 5 strict matches exist. Only matching rows are scored. Order
    // is (tier, score desc, id); the cursor stays a node id and its position is looked up in the
    // same snapshot (keyset). A cursor that is no longer in the result set ends the listing
    // (empty page) rather than restarting it, so clients that follow nextCursor cannot loop.
    const loose = looseQuery(q.text ?? "");
    const rankedSql =
      base +
      `, q AS (SELECT websearch_to_tsquery('english',$4) AS wq,
          CASE WHEN $14::text IS NULL THEN NULL ELSE websearch_to_tsquery('english',$14) END AS aq,
          CASE WHEN $15::text IS NULL THEN NULL ELSE websearch_to_tsquery('english',$15) END AS nq),
      strict AS (SELECT n.* FROM n, q WHERE ${filters} AND ${strictMatch.replaceAll("websearch_to_tsquery('english',$4)", "q.wq")}),
      loose AS (SELECT n.* FROM n, q WHERE q.aq IS NOT NULL
        AND (SELECT count(*) FROM (SELECT 1 FROM strict LIMIT 5) s)<5
        AND ${filters} AND search @@ q.aq AND NOT (q.nq IS NOT NULL AND search @@ q.nq)
        AND NOT EXISTS (SELECT 1 FROM strict WHERE strict.id=n.id)),
      pool AS (SELECT s.*, 0 AS tier, ts_rank(s.search,q.wq)+similarity(lower(s.title),lower($4)) AS score
          FROM strict s, q
        UNION ALL SELECT l.*, 1 AS tier, ts_rank(l.search,q.aq)+similarity(lower(l.title),lower($4)) AS score
          FROM loose l, q),
      cur AS (SELECT tier AS ct, score AS cs, id AS cid FROM pool WHERE id=$12::uuid)
      SELECT ${NODE_COLUMNS.map((c) => `pool.${c}`).join(",")}, pool.tier, pool.score, false AS seeds_truncated FROM pool WHERE
        ($12::uuid IS NULL OR EXISTS (SELECT 1 FROM cur WHERE
          pool.tier>ct OR (pool.tier=ct AND (pool.score<cs OR (pool.score=cs AND pool.id>cid)))))
      ORDER BY tier, score DESC, id LIMIT $13`;
    const r = await s.c.query<Row>(
      ranked
        ? rankedSql
        : traversal +
            `SELECT ${NODE_COLUMNS.join(",")},${neighbourhood ? "(SELECT count(*) FROM seed_candidates)>100" : "false"} AS seeds_truncated FROM n WHERE ${neighbourhood ? "true" : "($4::text IS NULL OR search @@ websearch_to_tsquery('english',$4) OR lower(title) % lower($4) OR strpos(lower(title||' '||body),lower($4))>0)"}
      AND ($5::text[] IS NULL OR type=ANY($5)) AND ($6::text[] IS NULL OR layer=ANY($6))
      AND ($7::text[] IS NULL OR status=ANY($7)) AND ($8::text[] IS NULL OR derivation=ANY($8))
      AND ${neighbourhood ? "true" : "($9::text IS NULL OR client_key=$9)"} AND ($10::text IS NULL OR namespace=$10) AND ${neighbourhood ? "id IN(SELECT id FROM walk)" : "($11::uuid IS NULL OR id=$11)"}
      AND ($12::uuid IS NULL OR id>$12) ${neighbourhood ? "" : "AND ($14::bigint IS NULL OR graph_revision>$14)"} ORDER BY id LIMIT $13`,
      [
        ...s.args,
        q.text ?? null,
        q.types ?? null,
        q.layers ?? null,
        q.statuses ?? null,
        q.derivations ?? null,
        q.clientKey ?? null,
        q.namespace ?? null,
        q.nodeId ?? null,
        q.cursor ?? null,
        limit + 1,
        ...(neighbourhood ? [depth, q.direction ?? "both", q.relations ?? null] : []),
        ...(ranked ? [loose.any, loose.not] : []),
        ...(!ranked && !neighbourhood ? [since] : []),
      ],
    );
    const truncated = r.rows.length > limit;
    const nodes = r.rows.slice(0, limit).map((r) => nodeFrom(r, r.provenance));
    const all = await this.edges(
      s,
      nodes.map((n) => n.id),
      q.relations,
      q.direction,
      q.nodeId && depth === 0 ? [q.nodeId] : undefined,
      q.incidentEdges ?? false,
      q.layers?.includes("documents") ?? false,
    );
    const result: GraphResult = {
      nodes,
      edges: all.slice(0, 600),
      revision: s.revision,
      readContext: s.args[1] === true,
      truncated: truncated || all.length > 600 || !!r.rows[0]?.seeds_truncated,
      ...(r.rows[0]?.seeds_truncated
        ? { notice: "Search seed limit reached; narrow the query." }
        : {}),
    };
    // Reserve space for continuation metadata. Never slice serialized JSON.
    const size = budgetMeter<GraphResult>(["nodes", "edges"]);
    while (size(result) > 74000 && (result.edges.length || result.nodes.length)) {
      result.truncated = true;
      if (q.incidentEdges && result.nodes.length > 1) {
        // Paged readers resume at nextCursor, so drop trailing nodes (and edges that touch
        // only them) rather than edges: the next page brings those nodes and their edges.
        result.nodes.pop();
        const keptIds = new Set(result.nodes.map((n) => n.id));
        result.edges = result.edges.filter((e) => keptIds.has(e.from) || keptIds.has(e.to));
      } else if (result.edges.length) result.edges.pop();
      else result.nodes.pop();
    }
    if (nodes.length === 0 && r.rows.length > 0)
      throw new GraphError(413, "node_too_large", "Node exceeds read budget");
    const kept = new Set(result.nodes.map((n) => n.id));
    result.edges = result.edges.filter((e) =>
      q.incidentEdges ? kept.has(e.from) || kept.has(e.to) : kept.has(e.from) && kept.has(e.to),
    );
    if (result.truncated && result.nodes.length)
      result.nextCursor =
        result.nodes[Math.min(r.rows.length, result.nodes.length, limit) - 1]?.id ?? "";
    return result;
  }
  /** Document pages use a latest-first stable keyset inside the same authorized snapshot. */
  viewPage(
    principal: GraphPrincipal,
    projectId: string,
    types: string[],
    cursor?: string,
  ): Promise<GraphResult> {
    if (cursor) id(cursor);
    return this.read(principal, projectId, false, async (s) => {
      const r = await s.c.query<Row>(
        graphVisibility(true, "true", "g.type=ANY($4::text[]) OR g.id=$5::uuid") +
          `SELECT ${NODE_COLUMNS.join(",")} FROM n WHERE type=ANY($4::text[]) AND
        ($5::uuid IS NULL OR (created_at,id)<(SELECT created_at,id FROM n WHERE id=$5))
        ORDER BY created_at DESC,id DESC LIMIT 101`,
        [...s.args, types, cursor ?? null],
      );
      const nodes: GraphNode[] = [];
      let size = 200;
      for (const row of r.rows.slice(0, 100)) {
        const node = nodeFrom(row, row.provenance);
        if (size + bytes(node) > 50000) break;
        nodes.push(node);
        size += bytes(node);
      }
      const all = await this.edges(
        s,
        nodes.map((n) => n.id),
        undefined,
        "both",
        undefined,
        true,
      );
      const result: GraphResult = {
        nodes,
        edges: [],
        revision: s.revision,
        truncated: r.rows.length > nodes.length || all.length > 600,
      };
      for (const edge of all.slice(0, 600)) {
        if (bytes(result) + bytes(edge) > 74000) {
          result.truncated = true;
          break;
        }
        result.edges.push(edge);
      }
      if (!nodes.length && r.rows.length)
        throw new GraphError(413, "node_too_large", "Node exceeds view budget");
      if (result.truncated && nodes.length) result.nextCursor = nodes.at(-1)?.id ?? "";
      return result;
    });
  }
  /** Document tree for a project: core documents always, others when they have readable pages. */
  documentTree(principal: GraphPrincipal, projectId: string): Promise<DocumentTree> {
    return this.read(principal, projectId, false, async (s) =>
      documentTreeOf(await loadDocuments(s.c, projectId, !!s.args[1]), s.revision),
    );
  }
  /** One page with resolved citations and staleness; 404 when absent or hidden from this reader. */
  documentPage(
    principal: GraphPrincipal,
    projectId: string,
    slug: string,
    pageId: string,
  ): Promise<DocumentPageRead> {
    id(pageId);
    return this.read(principal, projectId, false, async (s) => {
      const page = documentPageOf(
        await loadDocuments(s.c, projectId, !!s.args[1]),
        slug,
        pageId,
        s.revision,
      );
      if (!page) throw new GraphError(404, "not_found", "Page not found");
      return page;
    });
  }
  /** A document and its readable pages in reading order, or null when it has none. */
  documentPages(
    principal: GraphPrincipal,
    projectId: string,
    slug: string,
  ): Promise<{ revision: number; document: LoadedDocument | null }> {
    return this.read(principal, projectId, false, async (s) => ({
      revision: s.revision,
      document:
        (await loadDocuments(s.c, projectId, !!s.args[1])).find(
          (d) => d.slug === slug && d.pages.length,
        ) ?? null,
    }));
  }
  queryGraph(
    principal: GraphPrincipal,
    projectId: string,
    query: GraphQuery,
  ): Promise<GraphResult> {
    return this.read(principal, projectId, query.includeInactive ?? false, (s) =>
      this.query(s, query),
    );
  }
  getNode(
    principal: GraphPrincipal,
    projectId: string,
    nodeId: string,
    edgeCursor?: string,
    includeInactive = false,
  ): Promise<{ node: GraphNode; edges: GraphEdge[]; truncated: boolean; nextEdgeCursor?: string }> {
    id(nodeId);
    if (edgeCursor) id(edgeCursor);
    return this.read(principal, projectId, includeInactive, async (s) => {
      const r = await s.c.query<Row>(
        graphVisibility(true, "true", "g.id=$4") +
          `SELECT ${NODE_COLUMNS.join(",")} FROM n WHERE id=$4`,
        [...s.args, nodeId],
      );
      const row = r.rows[0];
      if (!row) throw new GraphError(404, "not_found", "Node not found");
      const node = nodeFrom(row, row.provenance);
      const e = await s.c.query<Row>(
        edgeBase(
          true,
          "(g.from_id=$4 OR g.to_id=$4) AND ($5::uuid IS NULL OR g.id>$5)",
          "g.id=$4",
        ) +
          "SELECT * FROM e WHERE (from_id=$4 OR to_id=$4) AND ($5::uuid IS NULL OR id>$5) ORDER BY id LIMIT 301",
        [...s.args, nodeId, edgeCursor ?? null],
      );
      const result: {
        node: GraphNode;
        edges: GraphEdge[];
        truncated: boolean;
        nextEdgeCursor?: string;
      } = {
        node,
        edges: e.rows.slice(0, 300).map((r) => edgeFrom(r, r.provenance)),
        truncated: e.rows.length > 300,
      };
      const size = budgetMeter<typeof result>(["edges"]);
      while (size(result) > 74000 && result.edges.length) {
        result.edges.pop();
        result.truncated = true;
      }
      const lastEdge = result.edges.at(-1);
      if (result.truncated && lastEdge) result.nextEdgeCursor = lastEdge.id;
      if (bytes(result) > 75000)
        throw new GraphError(413, "node_too_large", "Node exceeds read budget");
      return result;
    });
  }
  paths(principal: GraphPrincipal, projectId: string, from: string, to: string, maxDepth = 4) {
    id(from);
    id(to);
    bound(maxDepth, 0, 6);
    return this.read(principal, projectId, false, async (s) => {
      const seen = new Set<string>();
      const parent = new Map<string, { id: string; edge: GraphEdge }>();
      let frontier = [from];
      let truncated = false;
      const start = await s.c.query<Row>(
        graphVisibility(true, "true", "g.id=ANY($4::uuid[])") +
          "SELECT id FROM n WHERE id=ANY($4::uuid[])",
        [...s.args, [from, to]],
      );
      if (new Set(start.rows.map((r) => r.id)).size !== (from === to ? 1 : 2))
        throw new GraphError(404, "not_found", "Node not found");
      seen.add(from);
      for (let d = 0; d < maxDepth && !seen.has(to) && frontier.length; d++) {
        const r = await s.c.query<Row>(
          edgeBase(
            true,
            "g.from_id=ANY($4::uuid[]) OR g.to_id=ANY($4::uuid[])",
            "g.id=ANY($4::uuid[])",
          ) +
            `SELECT * FROM e WHERE from_id=ANY($4::uuid[]) OR to_id=ANY($4::uuid[]) ORDER BY id LIMIT 601`,
          [...s.args, frontier],
        );
        truncated ||= r.rows.length > 600;
        const next: string[] = [];
        for (const row of r.rows.slice(0, 600)) {
          const edge = edgeFrom(row, row.provenance);
          const prev = frontier.includes(edge.from) ? edge.from : edge.to;
          const other = prev === edge.from ? edge.to : edge.from;
          if (!seen.has(other)) {
            if (seen.size >= 300) {
              truncated = true;
              continue;
            }
            seen.add(other);
            parent.set(other, { id: prev, edge });
            next.push(other);
          }
        }
        frontier = next;
      }
      const path: string[] = [],
        edges: GraphEdge[] = [];
      if (seen.has(to)) {
        let at = to;
        path.push(at);
        while (at !== from) {
          const p = parent.get(at);
          if (!p) throw new GraphError(500, "INVALID_PATH", "Invalid path state.");
          edges.unshift(p.edge);
          at = p.id;
          path.unshift(at);
        }
      }
      const result = { path, edges, revision: s.revision, truncated };
      if (bytes(result) > 75000)
        return {
          path: [] as string[],
          edges: [] as GraphEdge[],
          revision: s.revision,
          truncated: true,
        };
      return result;
    });
  }
  changedSince(
    principal: GraphPrincipal,
    projectId: string,
    revision: number,
    limit = 100,
    cursor?: string,
    layers?: string[],
  ) {
    bound(revision, 0, Number.MAX_SAFE_INTEGER);
    bound(limit, 1, 300);
    // Cursor is an offset into a fixed head snapshot; head changes force a fresh scan.
    let offset = 0,
      head: number | undefined;
    if (cursor) {
      const m = /^(\d+):(\d+)$/.exec(cursor);
      if (!m) throw new GraphError(400, "invalid_cursor", "Invalid change cursor");
      head = safeInteger(m[1]);
      offset = safeInteger(m[2]);
    }
    return this.read(principal, projectId, false, async (s) => {
      if (head !== undefined && head !== s.revision)
        throw new GraphError(409, "stale_cursor", "Graph changed; restart change scan");
      const r = await s.c.query<Row>(
        graphVisibility(
          layers?.includes("documents") ?? false,
          "g.graph_revision>$4",
          // A newly marked public node counts as changed at its mark revision (publish gate).
          edgeCandidates(
            "g.graph_revision>$4",
            "g.graph_revision>$4 OR EXISTS (SELECT 1 FROM graph_node_public mk WHERE mk.project_id=g.project_id AND mk.node_id=g.id AND mk.graph_revision>$4)",
            false,
          ),
        ) +
          `SELECT 'node' kind,g.id,g.revision,g.graph_revision,g.lifecycle FROM graph_nodes g JOIN n ON n.id=g.id
        WHERE g.project_id=$1 AND g.graph_revision>$4 AND
        ($2::boolean OR NOT EXISTS(SELECT 1 FROM graph_node_provenance p WHERE
          (p.project_id,p.id,p.revision)=(g.project_id,g.id,g.revision) AND p.locator->>'kind'='repo'))
        UNION ALL SELECT 'node',g.id,g.revision,mk.graph_revision,g.lifecycle
        FROM graph_nodes g JOIN graph_node_heads h USING(project_id,id,revision) JOIN n ON n.id=g.id
        JOIN graph_node_public mk ON mk.project_id=g.project_id AND mk.node_id=g.id
        WHERE g.project_id=$1 AND NOT $2::boolean AND mk.graph_revision>$4 AND g.graph_revision<=$4
        UNION ALL SELECT 'edge',g.id,g.revision,g.graph_revision,g.lifecycle FROM graph_edges g
        JOIN n a ON a.id=g.from_id JOIN n b ON b.id=g.to_id JOIN e ON e.id=g.id
        WHERE g.project_id=$1 AND g.graph_revision>$4 AND
        ($2::boolean OR NOT EXISTS(SELECT 1 FROM graph_edge_provenance p WHERE
          (p.project_id,p.id,p.revision)=(g.project_id,g.id,g.revision) AND p.locator->>'kind'='repo'))
        ORDER BY graph_revision,kind,id,revision LIMIT $5 OFFSET $6`,
        [s.args[0], s.args[1], true, revision, limit + 1, offset],
      );
      const changes = r.rows.slice(0, limit).map((r) => ({
        kind: r.kind,
        id: r.id,
        revision: safeInteger(r.revision),
        graphRevision: safeInteger(r.graph_revision),
        lifecycle: r.lifecycle,
      }));
      const truncated = r.rows.length > limit;
      // ADR 0003: compaction removed code revisions up to boundary_revision. Only readers that see
      // code (readContext) can miss them. An additive field on the success result, not an error,
      // because the enumerated changes remain valid; clients recover with a full current-head read.
      const retention = s.args[1]
        ? await s.c.query<{ boundary: string }>(
            "SELECT boundary_revision::text boundary FROM graph_code_retention WHERE project_id=$1",
            [s.args[0]],
          )
        : undefined;
      const boundary = safeInteger(retention?.rows[0]?.boundary ?? 0);
      return {
        changes,
        head: s.revision,
        revision: s.revision,
        truncated,
        ...(revision < boundary
          ? { retentionGap: { boundaryRevision: boundary, recover: "full_read" as const } }
          : {}),
        ...(truncated
          ? { nextCursor: `${String(s.revision)}:${String(offset + changes.length)}` }
          : {}),
      };
    });
  }
  activity(principal: GraphPrincipal, projectId: string, limit = 30, layers?: string[]) {
    bound(limit, 1, 100);
    return this.read(principal, projectId, false, async (s) => {
      const rows: (Row & { truncated: boolean })[] = [];
      let before: { createdAt: string; id: string } | undefined;
      while (rows.length < limit) {
        // Preserve PostgreSQL's microseconds in the keyset; JavaScript Date rounds to milliseconds.
        const batch = await s.c.query<{ id: string; created_at: string }>(
          `SELECT c.id,c.created_at::text FROM graph_contributions c WHERE c.project_id=$1
           AND ($2::timestamptz IS NULL OR (c.created_at,c.id)<($2,$3::text))
           ORDER BY c.created_at DESC,c.id DESC LIMIT ${String(ACTIVITY_BATCH_SIZE)}`,
          [projectId, before?.createdAt ?? null, before?.id ?? null],
        );
        if (!batch.rows.length) break;
        const r = await s.c.query<Row & { truncated: boolean }>(
          graphVisibilityIds(
            layers?.includes("documents") ?? false,
            "(g.id,g.revision) IN (SELECT id,revision FROM activity_edges)",
            `(g.id,g.revision) IN (SELECT endpoint.id,endpoint.revision FROM graph_node_heads endpoint
              WHERE endpoint.project_id=$1 AND endpoint.id = ANY(ARRAY(
                SELECT id FROM activity_nodes
                UNION SELECT unnest(ARRAY[from_id,to_id]) FROM activity_edges)))`,
            `activity_nodes AS MATERIALIZED (
              SELECT candidate.* FROM unnest($4::text[]) contribution(id)
              CROSS JOIN LATERAL (
                SELECT g.id,g.revision,g.contribution_id FROM graph_nodes g
                JOIN graph_node_heads h USING(project_id,id,revision)
                WHERE g.project_id=$1 AND g.contribution_id=contribution.id
                ORDER BY g.id LIMIT ${String(ACTIVITY_ID_CAP + 1)}
              ) candidate
            ), activity_edges AS MATERIALIZED (
              SELECT candidate.* FROM unnest($4::text[]) contribution(id)
              CROSS JOIN LATERAL (
                SELECT g.id,g.revision,g.contribution_id,g.from_id,g.to_id FROM graph_edges g
                JOIN graph_edge_heads h USING(project_id,id,revision)
                WHERE g.project_id=$1 AND g.contribution_id=contribution.id
                ORDER BY g.id LIMIT ${String(ACTIVITY_ID_CAP + 1)}
              ) candidate
            ), `,
          ) +
            // One grouped pass per CTE: CTE scans have no index, so per-row subqueries rescan them.
            // First 26 candidates of each kind all invisible: omit the contribution unless it is the caller's own.
            `, nc AS (SELECT n.contribution_id, (array_agg(n.id ORDER BY n.id))[1:${String(ACTIVITY_ID_CAP)}] ids
              FROM n JOIN activity_nodes candidate USING(id,contribution_id) GROUP BY n.contribution_id),
          ec AS (SELECT contribution_id, (array_agg(id ORDER BY id))[1:${String(ACTIVITY_ID_CAP)}] ids FROM e GROUP BY contribution_id),
          -- Count visible sampled rows only, so truncated says nothing about hidden rows.
          counts AS (SELECT contribution_id, bool_or(total>${String(ACTIVITY_ID_CAP)}) truncated FROM (
            SELECT n.contribution_id,count(*) total FROM n JOIN activity_nodes candidate USING(id,contribution_id) GROUP BY n.contribution_id
            UNION ALL SELECT contribution_id,count(*) total FROM e GROUP BY contribution_id
          ) totals GROUP BY contribution_id)
          SELECT c.id AS contribution_id,c.graph_revision,c.created_at,c.receipt->>'status' AS contribution_status,
          COALESCE(nc.ids,'{}'::uuid[]) AS node_ids, COALESCE(ec.ids,'{}'::uuid[]) AS edge_ids,
          COALESCE(counts.truncated,false) AS truncated
          FROM graph_contributions c LEFT JOIN nc ON nc.contribution_id=c.id LEFT JOIN ec ON ec.contribution_id=c.id
          LEFT JOIN counts ON counts.contribution_id=c.id
          WHERE c.project_id=$1 AND c.id=ANY($4::text[]) AND
          (($2::boolean AND c.actor_id=$5::uuid) OR nc.ids IS NOT NULL OR ec.ids IS NOT NULL)
          ORDER BY c.created_at DESC,c.id DESC`,
          [
            ...s.args,
            batch.rows.map((c) => c.id),
            principal.kind === "agent"
              ? principal.id
              : principal.kind === "human"
                ? principal.id
                : null,
          ],
        );
        rows.push(...r.rows);
        const last = batch.rows.at(-1);
        if (!last || batch.rows.length < ACTIVITY_BATCH_SIZE) break;
        before = { createdAt: last.created_at, id: last.id };
      }
      return {
        revision: s.revision,
        items: rows.slice(0, limit).map((r) => ({
          revision: safeInteger(r.graph_revision),
          contributionId: r.contribution_id,
          status: r.contribution_status,
          nodeIds: r.node_ids,
          edgeIds: r.edge_ids,
          truncated: r.truncated,
          visibleChanges: r.node_ids.length + r.edge_ids.length,
          createdAt: new Date(r.created_at).toISOString(),
          summary:
            r.contribution_status === "applied"
              ? "Structurally checked/applied graph contribution"
              : "Contribution returned with conflicts",
        })),
      };
    });
  }
  queryEdges(
    principal: GraphPrincipal,
    projectId: string,
    namespace?: string,
    cursor?: string,
    limit = 200,
    includeInactive = false,
    /** Only heads written after this graph revision (#145). */
    since?: number,
    layers?: string[],
  ) {
    bound(limit, 1, 300);
    if (since !== undefined) bound(since, 0, Number.MAX_SAFE_INTEGER);
    if (cursor) id(cursor);
    return this.read(principal, projectId, includeInactive, async (s) => {
      // Page edge heads first, then run the visibility CTEs on that page only, so the cost follows
      // the page and not the project (#228). Pages the caller cannot see are skipped, up to a bound.
      const rows: Row[] = [];
      let scanned = cursor ?? null;
      let more = true;
      for (let round = 0; more && rows.length <= limit && round < EDGE_PAGE_ROUNDS; round++) {
        const page = await s.c.query<Row>(
          `SELECT g.id FROM graph_edge_heads h JOIN graph_edges g USING(project_id,id,revision)
          WHERE g.project_id=$1 AND ($2::text IS NULL OR g.properties->>'contextNamespace'=$2) AND ($3::uuid IS NULL OR g.id>$3)
          AND ($4::bigint IS NULL OR g.graph_revision>$4) AND ($5::boolean OR g.lifecycle='active') ORDER BY g.id LIMIT $6`,
          [projectId, namespace ?? null, scanned, since ?? null, includeInactive, EDGE_PAGE_SIZE],
        );
        const ids = page.rows.map((r) => r.id);
        more = ids.length === EDGE_PAGE_SIZE;
        if (!ids.length) break;
        scanned = ids[ids.length - 1] ?? scanned;
        const visibleRows = await s.c.query<Row>(
          // The ids are heads already, so endpoint candidates skip the head join.
          graphVisibility(
            layers?.includes("documents") ?? false,
            "g.id = ANY($4::uuid[])",
            edgeCandidates("g.id = ANY($4::uuid[])", "false", false),
          ) + "SELECT * FROM e ORDER BY id",
          [...s.args, ids],
        );
        rows.push(...visibleRows.rows);
      }
      const result = { rows };
      const edges: GraphEdge[] = [];
      let size = 200;
      for (const row of result.rows.slice(0, limit)) {
        const edge = edgeFrom(row, row.provenance);
        if (size + bytes(edge) > 74000) break;
        edges.push(edge);
        size += bytes(edge);
      }
      if (!edges.length && result.rows.length)
        throw new GraphError(413, "edge_too_large", "Edge exceeds read budget.");
      // Page budget spent before the limit filled: continue after the last head scanned.
      const unscanned = more && result.rows.length <= limit;
      const truncated = result.rows.length > edges.length || unscanned;
      const nextCursor = edges.length < result.rows.length ? edges.at(-1)?.id : scanned;
      return {
        edges,
        revision: s.revision,
        truncated,
        ...(truncated && nextCursor ? { nextCursor } : {}),
      };
    });
  }
}
