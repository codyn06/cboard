// Shared types for the cboard MVP prototype (server, client, MCP, tests).

export type Role = "owner" | "admin" | "editor" | "viewer";
export type Visibility = "private" | "public";
export type Surface = "human" | "ai";
export type Scope = "read" | "write_ai_board" | "contribute";

export interface User {
  id: string;
  name: string;
  color: string;
}

export interface Project {
  id: string;
  name: string;
  description: string;
  visibility: Visibility;
  createdAt: string;
}

export interface Member {
  projectId: string;
  userId: string;
  role: Role;
}

export interface AgentToken {
  id: string;
  label: string;
  token: string;
  userId: string;
  projectId: string;
  scopes: Scope[];
  createdAt: string;
  revokedAt: string | null;
}

export type Principal =
  | { kind: "human"; userId: string }
  | { kind: "agent"; tokenId: string; userId: string; projectId: string }
  | { kind: "anonymous" };

export interface Board {
  id: string;
  projectId: string;
  surface: Surface;
  name: string;
  /** Archived boards are hidden from lists by default, readable by id, never writable. */
  archived: boolean;
  createdBy: { kind: "human" | "agent" | "system"; id: string };
  createdAt: string;
  /** AI boards only: ids of the human boards it was built from. */
  sourceBoardIds?: string[];
}

// ---- Board elements -------------------------------------------------------

export interface ExcalidrawElement {
  id: string;
  type: string;
  version: number;
  versionNonce: number;
  isDeleted: boolean;
  index?: string | null;
  [key: string]: unknown;
}

export interface DerivedFrom {
  elementId: string;
  version: number;
}

export type AuthorKind = "human" | "agent";

export interface StoredElement {
  data: ExcalidrawElement;
  version: number;
  versionNonce: number;
  authorKind: AuthorKind;
  authorId: string;
  /** Who created the element. "human-authored" means createdByKind === "human". */
  createdByKind: AuthorKind;
  derivedFrom?: DerivedFrom[];
  /** Server-assigned, per-board monotonic. */
  seq: number;
}

export interface BoardDigest {
  untrusted: true;
  notice: string;
  text: string;
}

export interface ElementMeta {
  authorKind: AuthorKind;
  authorId: string;
  createdByKind: AuthorKind;
  derivedFrom?: DerivedFrom[];
  seq: number;
}

export interface BoardRead {
  board: Board;
  elements: ExcalidrawElement[];
  /** Per-element metadata for non-deleted elements (author, createdByKind, derivedFrom). */
  meta: Record<string, ElementMeta>;
  seq: number;
  digest: BoardDigest;
}

export type AgentOp =
  | {
      op: "create";
      element: Partial<ExcalidrawElement> & { type: string };
      derivedFrom?: DerivedFrom[];
    }
  | {
      op: "update";
      elementId: string;
      baseVersion: number;
      patch?: Record<string, unknown>;
      element?: Partial<ExcalidrawElement>;
    }
  | { op: "delete"; elementId: string; baseVersion: number };

export type AgentOpResult =
  | { index: number; status: "applied"; elementId: string; element: ExcalidrawElement }
  | {
      index: number;
      status: "rejected";
      code: "STALE_ELEMENT" | "HUMAN_AUTHORED_ELEMENT" | "NOT_FOUND" | "SCHEMA";
      message: string;
      current?: ExcalidrawElement;
    };

export interface AgentOpsResponse {
  boardId: string;
  seq: number;
  results: AgentOpResult[];
}

// ---- Graph ----------------------------------------------------------------

export type Layer = "research" | "planning" | "handoff" | "whiteboard" | "project_context";
export type Derivation = "extracted" | "inferred" | "ambiguous";

export interface Provenance {
  kind: "url" | "excerpt" | "board_element" | "repo" | "contribution" | "node";
  ref: string;
  detail?: string;
}

export interface Creator {
  tokenId: string;
  label: string;
  userId: string;
}

export interface GraphNode {
  id: string;
  projectId: string;
  type: string;
  title: string;
  body: string;
  status?: string;
  aliases: string[];
  layer: Layer;
  provenance: Provenance[];
  derivation?: Derivation;
  createdBy: Creator;
  revision: number;
  createdAt: string;
  updatedAt: string;
  clientKey?: string;
}

export interface GraphEdge {
  id: string;
  projectId: string;
  type: string;
  from: string;
  to: string;
  provenance: Provenance[];
  createdBy: Creator;
  revision: number;
}

export interface NodeTypeInfo {
  type: string;
  layer: Layer;
  label: string;
  shape: string;
  color: string;
}

export interface Registry {
  layers: { layer: Layer; label: string; nodeTypes: NodeTypeInfo[] }[];
  nodeTypes: NodeTypeInfo[];
  relations: { type: string; label: string }[];
}

export interface GraphQuery {
  text?: string;
  types?: string[];
  layers?: string[];
  nodeId?: string;
  depth?: number;
  limit?: number;
}

export interface GraphResult {
  nodes: GraphNode[];
  edges: GraphEdge[];
  truncated: boolean;
}

export interface NodeDetail {
  node: GraphNode;
  edges: (GraphEdge & { direction: "out" | "in"; otherId: string; otherTitle: string })[];
}

export type ViewName = "prd" | "research" | "plan" | "handoff";

export interface ViewRelated {
  relation: string;
  direction: "out" | "in";
  nodeId: string;
  title: string;
}

export interface ViewSection {
  heading: string;
  nodes: (GraphNode & { related?: ViewRelated[] })[];
}

export interface ViewResult {
  view: ViewName;
  title: string;
  sections: ViewSection[];
  markdown: string;
}

// ---- Contributions --------------------------------------------------------

export interface ContributionNodeInput {
  clientKey?: string;
  /** Local temp ref (for example "n1") usable as an edge endpoint in this batch. */
  ref?: string;
  type: string;
  title: string;
  body?: string;
  status?: string;
  aliases?: string[];
  provenance?: Provenance[];
  derivation?: Derivation;
}

export interface ContributionEdgeInput {
  type: string;
  /** Existing node id OR a `ref` from this batch. */
  from: string;
  to: string;
  provenance?: Provenance[];
}

export interface ContributionRevisionInput {
  nodeId: string;
  expectedRevision: number;
  title?: string;
  body?: string;
  status?: string;
  aliases?: string[];
}

export interface ContributionInput {
  contributionId?: string;
  summary?: string;
  nodes?: ContributionNodeInput[];
  edges?: ContributionEdgeInput[];
  revisions?: ContributionRevisionInput[];
}

export type ConflictCode =
  | "STALE_REVISION"
  | "DUPLICATE_ENTITY"
  | "INVALID_TYPE"
  | "INVALID_RELATION"
  | "MISSING_ENDPOINT"
  | "TOO_LARGE"
  | "SCHEMA";

export interface Conflict {
  code: ConflictCode;
  /** For example "nodes[2]", "edges[0].from", "revisions[1]". */
  path: string;
  message: string;
  existing?: GraphNode;
}

export interface ContributionReceipt {
  contributionId: string;
  status: "applied" | "returned";
  /** ref (or "nodes[i]" when no ref) to created node id. */
  createdNodeIds: Record<string, string>;
  createdEdgeIds: string[];
  updatedNodeIds: string[];
  conflicts?: Conflict[];
}

export interface ActivityEntry {
  contributionId: string;
  projectId: string;
  at: string;
  agentLabel: string;
  userName: string;
  status: "applied" | "returned";
  summary: string;
  counts: { nodes: number; edges: number; revisions: number };
  conflicts: Conflict[];
}

// ---- WebSocket protocol ---------------------------------------------------

export interface PresenceUser {
  connId: string;
  userId: string | null;
  name: string;
  color: string;
  kind: "human" | "agent" | "anonymous";
}

export interface ActorRef {
  kind: "human" | "agent" | "anonymous";
  id: string;
  name: string;
}

export type ClientMessage =
  | { type: "hello"; lastSeq?: number }
  | { type: "ops"; elements: ExcalidrawElement[] }
  | {
      type: "cursor";
      x: number;
      y: number;
      tool?: string;
      selectedElementIds?: Record<string, boolean>;
    };

export type ServerMessage =
  | {
      type: "snapshot";
      elements: ExcalidrawElement[];
      meta: Record<string, ElementMeta>;
      seq: number;
      readOnly: boolean;
      you: PresenceUser;
    }
  | {
      type: "delta";
      elements: ExcalidrawElement[];
      meta: Record<string, ElementMeta>;
      seq: number;
      by: ActorRef;
      /** Present only on the reply to a resumable `hello` (lastSeq within the log window). */
      readOnly?: boolean;
      you?: PresenceUser;
    }
  | { type: "presence"; users: PresenceUser[] }
  /** Pushed when this connection's effective write access changes (role change, token revoked...). */
  | { type: "permissions"; readOnly: boolean }
  | { type: "cursor"; connId: string; name: string; color: string; x: number; y: number }
  | { type: "error"; code: string; message: string };

// ---- HTTP shapes ----------------------------------------------------------

export interface ProjectDetail {
  project: Project;
  boards: Board[];
  members: (Member & { name: string })[];
  role: Role | null;
  canEdit: boolean;
  canShare: boolean;
}

export interface ApiError {
  error: { code: string; message: string };
}
