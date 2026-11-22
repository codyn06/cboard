import { AccessError, AccessService, type GraphPrincipal } from "@cboard/access";
import { handWrittenSql } from "@cboard/graph";
import type pg from "pg";

/**
 * Publish gate (#192): a person marks one hand-written graph node public or private. Agents do it
 * through submit_contribution (packages/graph). Access is the graph.publish Cedar action (editor or
 * higher); outsiders and readers who may not publish get not_found / forbidden from the access check.
 */
export class NodeVisibilityService {
  private readonly access: AccessService;
  constructor(
    private readonly pool: pg.Pool,
    access?: AccessService,
  ) {
    this.access = access ?? new AccessService(pool);
  }

  /** Idempotent. 404 for an unknown node, 400 for a repo-derived or project_context node. */
  async set(
    principal: GraphPrincipal,
    projectId: string,
    nodeId: string,
    value: unknown,
  ): Promise<{ id: string; public: boolean }> {
    if (principal.kind !== "human") throw new AccessError(404, "not_found");
    if (typeof value !== "boolean") throw new AccessError(400, "INVALID_PUBLIC");
    const c = await this.pool.connect();
    let discard = false;
    try {
      await c.query("BEGIN");
      await this.access.authorize(principal, projectId, "graph.publish", c);
      if (!/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(nodeId))
        throw new AccessError(404, "not_found");
      // Same lock and sequence as a contribution, taken before the node check so a concurrent
      // revision cannot make the node unpublishable in between; a change advances the graph
      // revision, so changed_since readers without project context see a newly published node.
      await c.query("SELECT pg_advisory_xact_lock(hashtextextended($1::uuid::text,0))", [
        projectId,
      ]);
      const node = await c.query<{ hand_written: boolean }>(
        `SELECT ${handWrittenSql("n", "t.layer")} AS hand_written
         FROM graph_node_heads h JOIN graph_nodes n USING(project_id,id,revision) JOIN graph_node_types t USING(type)
         WHERE h.project_id=$1 AND h.id=$2`,
        [projectId, nodeId],
      );
      const row = node.rows[0];
      if (!row) throw new AccessError(404, "not_found");
      if (value && !row.hand_written) throw new AccessError(400, "NOT_PUBLISHABLE");
      const next =
        Number(
          (
            await c.query<{ revision: string }>(
              "SELECT revision::text FROM graph_sequences WHERE project_id=$1",
              [projectId],
            )
          ).rows[0]?.revision ?? 0,
        ) + 1;
      const changed = value
        ? await c.query(
            "INSERT INTO graph_node_public(project_id,node_id,set_by_kind,set_by,graph_revision) VALUES($1,$2,'human',$3,$4) ON CONFLICT DO NOTHING",
            [projectId, nodeId, principal.id, next],
          )
        : await c.query("DELETE FROM graph_node_public WHERE project_id=$1 AND node_id=$2", [
            projectId,
            nodeId,
          ]);
      if (changed.rowCount)
        await c.query(
          "INSERT INTO graph_sequences(project_id,revision) VALUES($1,$2) ON CONFLICT(project_id) DO UPDATE SET revision=EXCLUDED.revision",
          [projectId, next],
        );
      await c.query("COMMIT");
      return { id: nodeId, public: value };
    } catch (e) {
      discard = await c.query("ROLLBACK").then(
        () => false,
        () => true,
      );
      throw e;
    } finally {
      c.release(discard);
    }
  }
}
