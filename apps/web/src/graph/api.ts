export type Provenance =
  | {
      kind: "repo";
      repo: string;
      commit: string;
      path: string;
      startLine: number;
      endLine: number;
    }
  | { kind: "url"; ref: string }
  | { kind: "excerpt"; ref: string }
  | { kind: "node"; ref: string }
  | { kind: "contribution"; ref: string }
  | { kind: "board_element"; boardId: string; elementId: string; version: number };

export type Lifecycle = "active" | "superseded" | "merged_into" | "withdrawn";

export interface GraphNode {
  id: string;
  projectId: string;
  revision: number;
  type: string;
  layer: string;
  title: string;
  body: string;
  status?: string;
  aliases: string[];
  properties: Record<string, unknown>;
  provenance: Provenance[];
  derivation: "extracted" | "inferred" | "ambiguous";
  lifecycle: Lifecycle;
  clientKey?: string;
  namespace: string;
  createdBy: string;
  contributionId: string;
  createdAt: string;
  graphRevision: number;
  public: boolean;
  reason?: string;
  mergedInto?: string;
}

export interface GraphEdge {
  id: string;
  projectId: string;
  revision: number;
  type: string;
  from: string;
  to: string;
  provenance: Provenance[];
  properties: Record<string, unknown>;
  derivation: "extracted" | "inferred" | "ambiguous";
  lifecycle: Lifecycle;
  createdBy: string;
  contributionId: string;
  graphRevision: number;
  createdAt: string;
  reason?: string;
}

export interface GraphResult {
  notice?: string;
  readContext?: boolean;
  nodes: GraphNode[];
  edges: GraphEdge[];
  revision: number;
  truncated: boolean;
  nextCursor?: string;
}

/** Read-only graph HTTP API (`/v1/graph/...`), shared by the graph and document views. */
export async function graphGet<T>(path: string): Promise<T> {
  const response = await fetch(`/v1/graph/${path}`, { credentials: "same-origin" });
  if (!response.ok)
    throw new Error(
      response.status === 404
        ? "This project or node is unavailable."
        : `Request failed (${String(response.status)})`,
    );
  return response.json() as Promise<T>;
}

export const message = (e: unknown) => (e instanceof Error ? e.message : "Request failed");
