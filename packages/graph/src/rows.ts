import type { Provenance, GraphNode, GraphEdge } from "./types.js";
import { GraphError } from "./types.js";
import { NODE_LAYERS } from "./registry.js";
/** Typed projections of the migration-controlled graph tables and read CTEs. */
export interface Row {
  id: string;
  project_id: string;
  revision: number;
  type: string;
  title: string;
  body: string;
  status: string | null;
  aliases: string[];
  properties: Record<string, unknown>;
  provenance: Provenance[];
  derivation: GraphNode["derivation"];
  lifecycle: GraphNode["lifecycle"];
  namespace: string;
  client_key: string | null;
  created_by: string;
  contribution_id: string;
  created_at: Date;
  graph_revision: string;
  from_id: string;
  to_id: string;
  kind: "node" | "edge";
  visible_changes: number;
  seeds_truncated: boolean;
  node_ids: string[];
  edge_ids: string[];
  contribution_status: string;
  reason: string | null;
  merged_into: string | null;
  is_public: boolean;
}
export function safeInteger(value: unknown): number {
  const n = Number(value);
  if (!Number.isSafeInteger(n) || n < 0)
    throw new GraphError(500, "revision_range", "Revision exceeds safe integer range");
  return n;
}
const date = (v: Date | string): string => (v instanceof Date ? v.toISOString() : v);
export function nodeFrom(r: Row, provenance: Provenance[]): GraphNode {
  return {
    id: r.id,
    projectId: r.project_id,
    revision: safeInteger(r.revision),
    type: r.type as GraphNode["type"],
    layer: NODE_LAYERS[r.type as keyof typeof NODE_LAYERS],
    title: r.title,
    body: r.body,
    ...(r.status == null ? {} : { status: r.status }),
    aliases: r.aliases,
    properties: r.properties,
    provenance,
    derivation: r.derivation,
    lifecycle: r.lifecycle,
    namespace: r.namespace,
    ...(r.client_key == null ? {} : { clientKey: r.client_key }),
    createdBy: r.created_by,
    contributionId: r.contribution_id,
    createdAt: date(r.created_at),
    graphRevision: safeInteger(r.graph_revision),
    public: r.is_public,
    ...(r.reason ? { reason: r.reason } : {}),
    ...(r.merged_into ? { mergedInto: r.merged_into } : {}),
  };
}
export function edgeFrom(r: Row, provenance: Provenance[]): GraphEdge {
  return {
    id: r.id,
    projectId: r.project_id,
    revision: safeInteger(r.revision),
    type: r.type as GraphEdge["type"],
    from: r.from_id,
    to: r.to_id,
    properties: r.properties,
    provenance,
    derivation: r.derivation,
    lifecycle: r.lifecycle,
    createdBy: r.created_by,
    contributionId: r.contribution_id,
    graphRevision: safeInteger(r.graph_revision),
    createdAt: date(r.created_at),
    ...(r.reason ? { reason: r.reason } : {}),
  };
}
