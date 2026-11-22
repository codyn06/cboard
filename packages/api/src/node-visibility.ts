import { AccessError, AccessService, type GraphPrincipal } from "@cboard/access";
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
      const node = await c.query<{ layer: string; repo: boolean }>(
        `SELECT t.layer, EXISTS (SELECT 1 FROM graph_node_provenance p
           WHERE (p.project_id,p.id,p.revision)=(n.project_id,n.id,n.revision) AND p.locator->>'kind'='repo') AS repo
         FROM graph_node_heads h JOIN graph_nodes n USING(project_id,id,revision) JOIN graph_node_types t USING(type)
         WHERE h.project_id=$1 AND h.id=$2`,
        [projectId, nodeId],
      );
      const row = node.rows[0];
      if (!row) throw new AccessError(404, "not_found");
      if (value && (row.layer === "project_context" || row.repo))
        throw new AccessError(400, "NOT_PUBLISHABLE");
      if (value)
        await c.query(
          "INSERT INTO graph_node_public(project_id,node_id,set_by_kind,set_by) VALUES($1,$2,'human',$3) ON CONFLICT DO NOTHING",
          [projectId, nodeId, principal.id],
        );
      else
        await c.query("DELETE FROM graph_node_public WHERE project_id=$1 AND node_id=$2", [
          projectId,
          nodeId,
        ]);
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
