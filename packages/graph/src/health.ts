import { AccessService, type GraphPrincipal } from "@cboard/access";
import type pg from "pg";
import { OPEN_STATUSES, STALE_OPEN_TYPES, STATUS_VOCABULARY, knowledgeTypes } from "./guide.js";
import { loadDocuments } from "./documents-read.js";
import { GraphError } from "./types.js";

export interface HealthExample {
  id: string;
  type: string;
  title: string;
  status: string | null;
}
export interface HealthBucket {
  count: number;
  examples: HealthExample[];
}
export interface StalePageExample {
  id: string;
  title: string;
  /** Document slug. */
  document: string;
  /** Cited nodes changed since the page was written. */
  changed: number;
}
export interface GraphHealth {
  revision: number;
  /** Document pages whose cited nodes changed after the page was written (refresh by revision). */
  stalePages: { count: number; examples: StalePageExample[] };
  orphans: HealthBucket;
  staleOpen: HealthBucket;
  activeHandoffs: HealthBucket;
  unknownStatus: HealthBucket;
}

const EXAMPLES = 5;
const STALE_DAYS = 7;
const uuid = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

/**
 * Read-only gap report over head revisions of active knowledge-layer nodes. Bounded: every bucket
 * is a count plus at most five examples. Authorization matches query_graph reads.
 */
export class GraphHealthService {
  constructor(
    private readonly pool: pg.Pool,
    private readonly access: AccessService,
  ) {}

  async health(
    principal: GraphPrincipal,
    projectId: string,
    /** Reference clock; tests inject it because graph rows are append-only. */
    now: Date = new Date(),
  ): Promise<GraphHealth> {
    if (!uuid.test(projectId)) throw new GraphError(400, "INVALID_REQUEST", "Invalid project id.");
    const c = await this.pool.connect();
    let discard = false;
    try {
      await c.query("BEGIN TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY");
      await c.query("SET LOCAL statement_timeout='3000ms'");
      const access = await this.access.authorize(principal, projectId, "graph.read", c);
      const head = await c.query<{ revision: string }>(
        "SELECT revision::text FROM graph_sequences WHERE project_id=$1",
        [projectId],
      );
      // Non-members never see nodes backed by repository provenance, nor hand-written nodes that are
      // not marked public (same rule as query_graph).
      const sql = `
        WITH k AS MATERIALIZED (
          SELECT n.id, n.type, n.title, n.status, n.created_at FROM graph_node_heads h
          JOIN graph_nodes n USING(project_id,id,revision)
          WHERE n.project_id=$1 AND n.lifecycle='active' AND n.type=ANY($2::text[])
            AND ($3::boolean OR NOT EXISTS (SELECT 1 FROM graph_node_provenance p
              WHERE (p.project_id,p.id,p.revision)=(n.project_id,n.id,n.revision) AND p.locator->>'kind'='repo'))
            AND ($3::boolean OR EXISTS (SELECT 1 FROM graph_node_public np WHERE np.project_id=n.project_id AND np.node_id=n.id))
        ), linked AS MATERIALIZED (
          SELECT e.from_id id FROM graph_edge_heads h JOIN graph_edges e USING(project_id,id,revision)
          WHERE e.project_id=$1 AND e.lifecycle='active'
          UNION SELECT e.to_id FROM graph_edge_heads h JOIN graph_edges e USING(project_id,id,revision)
          WHERE e.project_id=$1 AND e.lifecycle='active'
        ), b AS (
          SELECT 'orphans' bucket, k.* FROM k WHERE NOT EXISTS (SELECT 1 FROM linked l WHERE l.id=k.id)
          UNION ALL
          SELECT 'staleOpen', k.* FROM k WHERE k.type=ANY($4::text[]) AND k.status=ANY($5::text[])
            AND k.created_at < $9::timestamptz - ($6::int * interval '1 day')
          UNION ALL
          -- One active node per type is normal; report the older extra ones (to supersede).
          SELECT 'activeHandoffs', k.* FROM k WHERE k.type IN ('status_update','handoff_note')
            AND EXISTS (SELECT 1 FROM k newer WHERE newer.type=k.type
              AND (newer.created_at,newer.id) > (k.created_at,k.id))
          UNION ALL
          SELECT 'unknownStatus', k.* FROM k WHERE k.status IS NOT NULL AND k.status<>''
            AND ($7::jsonb ? k.type) AND NOT (($7::jsonb -> k.type) ? k.status)
        ), r AS (
          SELECT b.*, count(*) OVER (PARTITION BY bucket) total,
            row_number() OVER (PARTITION BY bucket ORDER BY created_at, id) rn FROM b
        )
        SELECT bucket, total::int, id, type, title, status FROM r WHERE rn<=$8 ORDER BY bucket, rn`;
      const r = await c.query<{
        bucket: Exclude<keyof GraphHealth, "revision" | "stalePages">;
        total: number;
        id: string;
        type: string;
        title: string;
        status: string | null;
      }>(sql, [
        projectId,
        knowledgeTypes(),
        access.readContext,
        [...STALE_OPEN_TYPES],
        [...OPEN_STATUSES],
        STALE_DAYS,
        JSON.stringify(STATUS_VOCABULARY),
        EXAMPLES,
        now.toISOString(),
      ]);
      const stalePages: StalePageExample[] = (
        await loadDocuments(c, projectId, access.readContext)
      ).flatMap((d) =>
        d.pages
          .filter((p) => p.stale.length)
          .map((p) => ({ id: p.id, title: p.title, document: d.slug, changed: p.stale.length })),
      );
      await c.query("COMMIT");
      const empty = (): HealthBucket => ({ count: 0, examples: [] });
      const out: GraphHealth = {
        revision: Number(head.rows[0]?.revision ?? 0),
        stalePages: { count: stalePages.length, examples: stalePages.slice(0, EXAMPLES) },
        orphans: empty(),
        staleOpen: empty(),
        activeHandoffs: empty(),
        unknownStatus: empty(),
      };
      for (const row of r.rows) {
        const bucket = out[row.bucket];
        bucket.count = row.total;
        bucket.examples.push({ id: row.id, type: row.type, title: row.title, status: row.status });
      }
      return out;
    } catch (error) {
      discard = await c.query("ROLLBACK").then(
        () => false,
        () => true,
      );
      throw error;
    } finally {
      c.release(discard);
    }
  }
}
