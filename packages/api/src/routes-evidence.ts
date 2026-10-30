import type { Uuid } from "@cboard/contracts";
import { fromRow, specOf, type Db } from "@cboard/postgres";

/**
 * Thin read-only routes the web app needs on top of the generic record reads. Both are scoped
 * by the session principal or by a membership-checked workspace id taken from the path: nothing
 * here accepts an identity from a body, header or query.
 */

/** Workspaces in which the principal is an active human member, oldest id first. */
export async function memberWorkspaces(db: Db, principal: Uuid): Promise<Uuid[]> {
  const result = await db.pool.query<{ workspace_id: Uuid }>(
    `SELECT workspace_id FROM workspace_members
     WHERE principal_id = $1 AND kind = 'human' AND removed_at IS NULL
     ORDER BY workspace_id`,
    [principal],
  );
  return result.rows.map((row) => row.workspace_id);
}

export interface SnapshotStructureView {
  snapshot_id: Uuid;
  /** Null for a snapshot written without parsed structure (for example a bare AddSource). */
  structure: unknown;
  parse_issues: unknown;
}

/** The parsed block structure of one immutable snapshot, or null if it is not in the workspace. */
export async function snapshotStructure(
  db: Db,
  workspace: Uuid,
  snapshotId: Uuid,
): Promise<SnapshotStructureView | null> {
  const result = await db.pool.query<{ structure: unknown; parse_issues: unknown }>(
    `SELECT structure, parse_issues FROM source_snapshots WHERE workspace_id = $1 AND id = $2`,
    [workspace, snapshotId],
  );
  const row = result.rows[0];
  return row
    ? { snapshot_id: snapshotId, structure: row.structure, parse_issues: row.parse_issues }
    : null;
}

export interface RelationshipRevision {
  revision: number;
  content: Record<string, unknown>;
}

/**
 * Every stored revision of one relationship, oldest first (INV-27). A review names the
 * relationship revision it judged; this is how a reader learns which claim revision that
 * revision was bound to, so a later rebinding is never read back into an earlier review.
 */
export async function relationshipHistory(
  db: Db,
  workspace: Uuid,
  relationshipId: Uuid,
): Promise<RelationshipRevision[] | null> {
  const spec = specOf("EvidenceRelationship");
  const result = await db.pool.query<Record<string, unknown>>(
    `SELECT * FROM ${spec.table} WHERE workspace_id = $1 AND id = $2 ORDER BY revision`,
    [workspace, relationshipId],
  );
  if (result.rows.length === 0) return null;
  return result.rows.map((row) => ({
    revision: row["revision"] as number,
    content: fromRow(spec, row),
  }));
}
