import type { Uuid } from "./ids.js";
import type { CommitEffect, Principal, ProposalState, TargetRef } from "./records.js";

export const OPERATION_NAMES = [
  "AddSource",
  "CreateExcerpt",
  "CreateClaim",
  "ReviseClaim",
  "CreateEvidenceRelationship",
  "RecordReview",
  "AssessRelationship",
  "CreateCard",
  "MoveCard",
  "SubmitProposal",
  "ApproveProposal",
  "RejectProposal",
  "CreateBoard",
  "CreateFrame",
  "AppendStrokeChunk",
  "SealStroke",
  "ApplyProposal",
] as const;
export type OperationName = (typeof OPERATION_NAMES)[number];

export type CedarAction = "propose" | "apply" | "review" | "approve";

export type Authority =
  | { kind: "Manual"; approval_id: Uuid }
  | { kind: "Auto"; policy_id: Uuid; policy_revision: number };

export interface OperationEnvelope<P = unknown> {
  operation_id: Uuid;
  workspace_id: Uuid;
  name: OperationName;
  actor: Principal & { job_id: Uuid | null };
  on_behalf_of: Uuid;
  authz_context: {
    action: CedarAction;
    policy_ref: { id: Uuid; revision: number } | null;
    approval_id: Uuid | null;
    grant_ref: { job_id: Uuid; revision: number } | null;
  };
  targets: TargetRef[];
  causation: { job_id: Uuid | null; operation_id: Uuid | null };
  idempotency_key: string;
  lease: { worker_id: string; fencing_token: number } | null;
  payload: P;
}

/** Stable reason codes. Handoff codes route Auto to NEEDS_REVIEW; the rest are REJECTED/CONFLICTED. */
export const HANDOFF_REASON_CODES = [
  "POLICY_EVALUATION_ERROR",
  "POLICY_DENIED",
  "POLICY_EXPIRED",
  "POLICY_REVISION_CHANGED",
  "PROTECTED_TARGET",
  "GRANT_MISSING",
  "GRANT_REVISION_CHANGED",
  "GRANT_REVOKED",
  "GRANT_EXPIRED",
  "GRANT_EXHAUSTED",
  "LEASE_STALE",
  "PERMISSION_REVOKED",
  "LIMIT_EXCEEDED",
  "CHECK_ERROR",
  "STRUCTURAL_WARNING",
] as const;
export type HandoffReasonCode = (typeof HANDOFF_REASON_CODES)[number];

export type RejectReasonCode =
  | "IDEMPOTENCY_KEY_REUSED"
  | "ENVELOPE_INVALID"
  | "PAYLOAD_INVALID"
  | "STRUCTURAL_VIOLATION"
  | "UNAUTHENTICATED"
  | "NOT_VISIBLE"
  | "AUTHORIZATION_DENIED"
  | "AUTHORIZATION_ERROR"
  | "REFERENCE_MISSING"
  | "TARGET_NOT_APPLIED"
  | "UNSUPPORTED_REF"
  | "STROKE_SEALED"
  | "PROPOSAL_SUPERSEDED"
  | "IDENTITY_CONFLICT"
  | "STROKE_DIGEST_MISMATCH";

export type ConflictReasonCode =
  | "STALE_PRECONDITION"
  | "ALREADY_EXISTS"
  | "APPROVAL_INVALID"
  | "SERIALIZATION_RETRY_EXHAUSTED"
  | "DUPLICATE_SOURCE";

/**
 * Infrastructure outcomes that write no receipt and leave the idempotency key free, so an
 * identical retry can succeed (Q2). Database/connection errors surface as thrown errors
 * and likewise write nothing. Every other REJECTED/CONFLICTED receipt is cached.
 */
export const TRANSIENT_REASON_CODES = ["SERIALIZATION_RETRY_EXHAUSTED"] as const;

export interface CurrentRevision {
  kind: TargetRef["kind"];
  id: Uuid;
  revision: number | null;
}

export interface AcceptedReceipt {
  outcome: "ACCEPTED";
  operation_id: Uuid;
  commit_id: Uuid;
  /** Decimal string: sequences may exceed JS safe integers. */
  commit_sequence: string;
  effect: CommitEffect;
  results: { kind: TargetRef["kind"]; id: Uuid; revision: number }[];
  proposal_state?: ProposalState;
  reason_codes?: HandoffReasonCode[];
  /** AssessRelationship only. */
  assessment?: AssessmentOutcome;
}

export interface RejectedReceipt {
  outcome: "REJECTED";
  operation_id: Uuid;
  reason_code: RejectReasonCode;
  explanation: string;
  repair_report?: import("./validation.js").ValidationReport;
  /** IDENTITY_CONFLICT: matching sources, only those the caller may read. */
  identity_conflicts?: SourceMatch[];
}

export interface ConflictedReceipt {
  outcome: "CONFLICTED";
  operation_id: Uuid;
  reason_code: ConflictReasonCode;
  current_revisions: CurrentRevision[];
  /** DUPLICATE_SOURCE: the existing source, only when the caller may read it. */
  duplicate?: SourceMatch;
}

export type Receipt = AcceptedReceipt | RejectedReceipt | ConflictedReceipt;

/** An existing source that matched an offered identity or content hash. */
export interface SourceMatch {
  source_id: Uuid;
  revision: number;
  matched: ("doi" | "arxiv" | "url" | "content_hash")[];
  identical_snapshot_id: Uuid | null;
}

/** A human acting through an interactive session rather than an operation envelope actor. */
export interface HumanSession {
  readonly kind: "human_session";
  readonly principal_id: Uuid;
  readonly session_id: string;
}

export interface SealStrokePayload {
  stroke_id: Uuid;
  board_id: Uuid;
  end_state: "completed" | "interrupted" | "abandoned";
  expected_chunk_count: number;
  last_chunk_digest: string;
}

/**
 * AssessRelationship payload. Human-only (INV-18, T14). `targets` must carry the relationship
 * (expected_revision = observed head, which must have assessment_state needs_reassessment) and
 * the claim (expected_revision = observed claim head). Never writes review_status/review_ids.
 */
export interface AssessRelationshipPayload {
  relationship_id: Uuid;
  /** Claim revision the human actually assessed the relationship against. */
  assessed_claim_ref: { id: Uuid; revision: number };
  comment: string | null;
}

/**
 * assessed_current: assessed revision == claim head at commit. A new relationship revision is
 * appended (claim_ref rebound to the assessed revision, assessment_state current).
 * assessed_historical: assessed revision < claim head. A relationship revision is appended with
 * claim_ref bound to the assessed revision; needs_reassessment is NOT cleared and review_status
 * and review_ids are untouched. relationship_revision is that new revision. The assessor and time
 * are the revision's created_by/created_at; the comment stays in the request digest.
 * A claim head that differs from the claim target's expected_revision is CONFLICTED
 * STALE_PRECONDITION with no writes.
 */
export type AssessmentOutcome =
  | {
      kind: "assessed_current";
      relationship_id: Uuid;
      relationship_revision: number;
      assessed_claim_revision: number;
    }
  | {
      kind: "assessed_historical";
      relationship_id: Uuid;
      relationship_revision: number;
      assessed_claim_revision: number;
      claim_head_revision: number;
    };

export type BatchEntryResult =
  | { status: "receipt"; receipt: Receipt }
  | { status: "not_attempted"; blocked_by: Uuid }
  | { status: "transport_error"; retryable: true };

/** Wire limits (bytes unless noted). */
export const RAW_CONTENT_MAX_BYTES = 5_242_880;
export const OPS_BODY_MAX_BYTES = 1_048_576;
export const BATCH_MAX_ENTRIES = 32;
export const INGEST_URL_BODY_MAX_BYTES = 16_384;
export const INGEST_TEXT_BODY_MAX_BYTES = 7_340_032;
