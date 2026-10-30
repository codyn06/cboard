/** Shapes of the API record reads (packages/api reads). Presentation types only. */

export interface Rec<C> {
  kind: string;
  id: string;
  /** Head revision for versioned kinds; 1 for immutable ones. */
  revision: number;
  content: C;
  created_by: unknown;
  created_operation_id: string;
}

export interface SourceContent {
  locator: unknown;
  identifiers: unknown;
  rights: string | null;
  latest_snapshot_id: string | null;
}

export interface SnapshotContent {
  source_id: string;
  retrieved_at: string;
  content_hash: string;
  parser_version: string;
  rights: string | null;
  /** Omitted from list responses; present when a snapshot is read by id. */
  content?: { media_type: string; text: string };
}

export interface ExcerptContent {
  snapshot_id: string;
  exact_quote: string;
  prefix: string | null;
  suffix: string | null;
  start_offset: number | null;
  end_offset: number | null;
  anchor_state: "resolved" | "unresolved";
}

export type ClaimContent = Record<string, unknown>;

export interface ClaimRevisionContent {
  claim_id: string;
  revision: number;
  text: string;
  scope: string;
}

export type ReviewStatus = "unreviewed" | "reviewed" | "rejected" | "changes_requested";
export type AssessmentState = "current" | "needs_reassessment";

export interface RelationshipContent {
  evidence_ref: { kind: string; id: string };
  claim_ref: { id: string; revision: number };
  type: string;
  explanation: string;
  review_status: ReviewStatus;
  assessment_state: AssessmentState;
  review_ids: string[];
}

export interface ReviewContent {
  target: { kind: string; id: string; revision: number };
  judgment: "reviewed" | "rejected" | "changes_requested";
  reviewer_id: string;
  reviewed_at: string;
  comment: string | null;
}

export interface RelationshipRevision {
  revision: number;
  content: RelationshipContent;
}

export interface SnapshotStructure {
  version: 1;
  blocks: { type: string; level?: number; start: number; end: number }[];
}

export interface ParseIssue {
  code: string;
  block_index: number | null;
  span: { start: number; end: number } | null;
}
