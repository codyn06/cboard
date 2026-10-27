import type { Uuid } from "./ids.js";

export type PrincipalKind = "human" | "agent";
export interface Principal {
  kind: PrincipalKind;
  id: Uuid;
}

export const RECORD_KINDS = [
  "Source",
  "SourceSnapshot",
  "Excerpt",
  "Claim",
  "ClaimRevision",
  "EvidenceRelationship",
  "Finding",
  "Decision",
  "Job",
  "Proposal",
  "Approval",
  "AutoPolicy",
  "Review",
  "Operation",
  "Commit",
  "Board",
  "Frame",
  "Stroke",
  "Card",
] as const;
export type RecordKind = (typeof RECORD_KINDS)[number];

export interface RecordMeta {
  id: Uuid;
  workspace_id: Uuid;
  created_at: string;
  created_by: Principal;
  created_operation_id: Uuid;
}

export interface TargetRef {
  kind: RecordKind;
  id: Uuid;
  /** null means "must not exist" for creations (contracts: revision rules). */
  expected_revision: number | null;
}

export type CanonicalRef =
  | { kind: RecordKind; id: Uuid; mode: "follow" }
  | { kind: RecordKind; id: Uuid; mode: "pinned"; revision?: number };

export type EvidenceType = "supports" | "challenges" | "qualifies" | "contextualizes";
/** Human-written only (INV-18): RecordReview is the sole writer of anything but unreviewed. */
export type ReviewStatus = "unreviewed" | "reviewed" | "rejected" | "changes_requested";
/** System-written: ReviseClaim flags relationships on the old claim revision (INV-27, T6). */
export type AssessmentState = "current" | "needs_reassessment";
export type ReviewJudgment = "reviewed" | "rejected" | "changes_requested";
export type AnchorState = "resolved" | "unresolved";
export type ExtractionMethod = "manual" | "rule" | "model" | "imported";

export type ProposalState =
  | "SUBMITTED"
  | "BLOCKED"
  | "NEEDS_REVIEW"
  | "APPROVED"
  | "PARTIALLY_APPLIED"
  | "APPLIED"
  | "REJECTED"
  | "SUPERSEDED";

export type CommitEffect = "active_graph" | "governance" | "presentation";

export interface Excerpt extends RecordMeta {
  snapshot_id: Uuid;
  exact_quote: string;
  prefix: string | null;
  suffix: string | null;
  start_offset: number | null;
  end_offset: number | null;
  anchor_state: AnchorState;
}

export interface Review extends RecordMeta {
  target: { id: Uuid; revision: number };
  reviewer_id: Uuid;
  reviewed_at: string;
  judgment: ReviewJudgment;
  comment: string | null;
}
