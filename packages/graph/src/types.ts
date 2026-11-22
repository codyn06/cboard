import { z } from "zod";
import { NODE_LAYERS, RELATIONS } from "./registry.js";

export const provenanceSchema = z.discriminatedUnion("kind", [
  z
    .object({
      kind: z.literal("repo"),
      repo: z.string().min(1).max(2048),
      commit: z.string().regex(/^[a-f0-9]{40}$/),
      path: z.string().min(1).max(2048),
      startLine: z.number().int().positive(),
      endLine: z.number().int().positive(),
    })
    .strict()
    .refine((p) => p.endLine >= p.startLine),
  z.object({ kind: z.literal("url"), ref: z.url().max(4096) }).strict(),
  z.object({ kind: z.literal("excerpt"), ref: z.uuid() }).strict(),
  z.object({ kind: z.literal("node"), ref: z.uuid() }).strict(),
  z.object({ kind: z.literal("contribution"), ref: z.string().min(1).max(200) }).strict(),
  z
    .object({
      kind: z.literal("board_element"),
      boardId: z.uuid(),
      elementId: z.string().min(1),
      version: z.number().int().nonnegative(),
    })
    .strict(),
]);
const provenance = z.array(provenanceSchema).min(1).max(30);
const nodeType = z.enum(
  Object.keys(NODE_LAYERS) as [keyof typeof NODE_LAYERS, ...(keyof typeof NODE_LAYERS)[]],
);
const derivation = z.enum(["extracted", "inferred", "ambiguous"]);
const lifecycle = z.enum(["active", "superseded", "merged_into", "withdrawn"]);
// Shared constraints. Revision fields must NOT carry defaults (#58): Zod 4 applies
// `.default()` even under `.optional()`, which would turn an omitted value into []/{} and wipe it.
const aliasesSchema = z.array(z.string().min(1).max(300)).max(30);
const propertiesSchema = z.record(z.string(), z.unknown());
/** Body byte limits (ADR 0002): document pages are prose, everything else is a short record. */
export const BODY_LIMIT = 8192;
export const DOCUMENT_PAGE_BODY_LIMIT = 32768;
/** Publish gate (#192): true marks the node public, false removes the mark. Needs graph.publish. */
const publicFlag = z.boolean().optional();
const fields = {
  title: z.string().min(1).max(300),
  body: z.string().max(DOCUMENT_PAGE_BODY_LIMIT).default(""),
  status: z.string().max(80).optional(),
  aliases: aliasesSchema.default([]),
  properties: propertiesSchema.default({}),
  provenance,
  derivation: derivation.default("extracted"),
};
export const nodeInputSchema = z
  .object({
    ref: z.string().min(1).max(200).optional(),
    clientKey: z.string().min(1).max(1024).optional(),
    namespace: z.string().min(1).max(200).default("default"),
    type: nodeType,
    ...fields,
    public: publicFlag,
  })
  .strict()
  .refine((n) => n.type === "document_page" || n.body.length <= BODY_LIMIT);
export const revisionSchema = z
  .object({
    nodeId: z.uuid(),
    expectedRevision: z.number().int().positive(),
    title: fields.title.optional(),
    body: z.string().max(DOCUMENT_PAGE_BODY_LIMIT).optional(),
    status: fields.status,
    aliases: aliasesSchema.optional(),
    properties: propertiesSchema.optional(),
    lifecycle: lifecycle.optional(),
    reason: z.string().min(1).max(2000).optional(),
    mergedInto: z.uuid().optional(),
    provenance,
    derivation: derivation.optional(),
    public: publicFlag,
  })
  .strict();
export const edgeInputSchema = z
  .object({
    type: z.enum(RELATIONS),
    from: z.string().min(1),
    to: z.string().min(1),
    provenance,
    derivation: derivation.default("extracted"),
    properties: propertiesSchema.default({}),
  })
  .strict();
export const contributionSchema = z
  .object({
    contributionId: z.string().min(1).max(200),
    summary: z.string().max(2000).default(""),
    baseRevision: z.number().int().nonnegative().optional(),
    nodes: z.array(nodeInputSchema).max(200).default([]),
    edges: z.array(edgeInputSchema).max(200).default([]),
    revisions: z.array(revisionSchema).max(200).default([]),
    edgeRevisions: z
      .array(
        z
          .object({
            edgeId: z.uuid(),
            expectedRevision: z.number().int().positive(),
            type: z.enum(RELATIONS).optional(),
            from: z.uuid().optional(),
            to: z.uuid().optional(),
            provenance,
            properties: propertiesSchema.optional(),
            derivation: derivation.optional(),
            lifecycle: lifecycle.optional(),
            reason: z.string().min(1).max(2000).optional(),
          })
          .strict(),
      )
      .max(200)
      .default([]),
  })
  .strict();
export type Provenance = z.infer<typeof provenanceSchema>;
export type Contribution = z.infer<typeof contributionSchema>;
export type Lifecycle = z.infer<typeof lifecycle>;
export interface GraphNode {
  id: string;
  projectId: string;
  revision: number;
  type: keyof typeof NODE_LAYERS;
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
  /** Marked public (publish gate #192): readers without project context see only marked nodes. */
  public: boolean;
  reason?: string;
  mergedInto?: string;
}
export interface GraphEdge {
  id: string;
  projectId: string;
  revision: number;
  type: (typeof RELATIONS)[number];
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
export interface Conflict {
  code: string;
  message: string;
  item?: number;
  currentRevision?: number;
}
/** Non-blocking guidance on a contribution (ORPHAN_NODE, STATUS_UNKNOWN, WEAK_RELATION). */
export interface ContributionWarning {
  code: string;
  message: string;
  /** Which input array the warning is about; `item` is the index in that array. */
  field?: "nodes" | "revisions" | "edges" | "edgeRevisions";
  item?: number;
}
export interface ContributionReceipt {
  contributionId: string;
  status: "applied" | "returned";
  conflicts: Conflict[];
  /** Always present on new receipts; receipts stored before warnings existed read back as []. */
  warnings: ContributionWarning[];
  nodeIds: string[];
  edgeIds: string[];
  graphRevision: number;
}
export interface GraphQuery {
  text?: string;
  types?: string[];
  layers?: string[];
  statuses?: string[];
  nodeId?: string;
  depth?: number;
  limit?: number;
  cursor?: string;
  relations?: string[];
  direction?: "in" | "out" | "both";
  includeInactive?: boolean;
  /** Only heads written after this graph revision; not combinable with text or depth (#145). */
  since?: number;
  derivations?: string[];
  clientKey?: string;
  namespace?: string;
  /** Also return edges with only one endpoint on this page, so paged reads keep cross-page edges. */
  incidentEdges?: boolean;
}
export interface GraphResult {
  notice?: string;
  /** Whether the current reader can see project context. May change without a graph revision. */
  readContext?: boolean;
  nodes: GraphNode[];
  edges: GraphEdge[];
  revision: number;
  truncated: boolean;
  nextCursor?: string;
}
export class GraphError extends Error {
  constructor(
    readonly status: number,
    readonly code: string,
    message: string,
  ) {
    super(message);
  }
}
