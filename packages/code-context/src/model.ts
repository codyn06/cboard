export interface Location {
  kind: "repo";
  repo: string;
  commit: string;
  path: string;
  startLine: number;
  endLine: number;
}
export interface NodeInput {
  ref?: string;
  clientKey: string;
  namespace: string;
  type: string;
  title: string;
  body: string;
  status?: string;
  properties: Record<string, unknown>;
  provenance: Location[];
  derivation: "extracted";
}
export interface EdgeInput {
  type: string;
  from: string;
  to: string;
  provenance: Location[];
  derivation: "extracted" | "inferred";
  properties: Record<string, unknown>;
}
export interface Snapshot {
  nodes: NodeInput[];
  edges: EdgeInput[];
}
export interface RemoteNode extends NodeInput {
  id: string;
  revision: number;
  lifecycle: string;
}
export interface RemoteEdge extends EdgeInput {
  id: string;
  revision: number;
  lifecycle: string;
}
export interface Revision {
  nodeId: string;
  expectedRevision: number;
  title?: string;
  body?: string;
  status?: string;
  properties?: Record<string, unknown>;
  provenance: Location[];
  derivation?: "extracted";
  lifecycle?: string;
  reason?: string;
}
export interface EdgeRevision {
  edgeId: string;
  expectedRevision: number;
  provenance: Location[];
  lifecycle: string;
  reason: string;
  properties?: Record<string, unknown>;
  derivation?: "extracted" | "inferred";
}
export interface Contribution {
  contributionId: string;
  summary: string;
  nodes: NodeInput[];
  edges: EdgeInput[];
  revisions: Revision[];
  edgeRevisions: EdgeRevision[];
}
export interface Receipt {
  status: "applied" | "returned";
  conflicts: unknown[];
  nodeIds: string[];
  edgeIds: string[];
  graphRevision: number;
}
export interface Result {
  nodes: RemoteNode[];
  edges: RemoteEdge[];
  revision: number;
  truncated: boolean;
  nextCursor?: string;
}
