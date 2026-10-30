import {
  newId,
  type CedarAction,
  type OperationEnvelope,
  type OperationName,
  type TargetRef,
  type Uuid,
} from "@cboard/contracts";

/**
 * Envelope construction for the human evidence loop. Every semantic write names a domain
 * operation with its full precondition envelope (targets with expected revisions). The actor is
 * the signed-in human acting for themselves; the server still derives identity from the
 * session cookie and rejects any mismatch (INV-18, AI-17).
 */
export interface Identity {
  workspaceId: string;
  principalId: string;
}

const ACTION: Partial<Record<OperationName, CedarAction>> = {
  RecordReview: "review",
  AssessRelationship: "review",
};

const creating = (kind: TargetRef["kind"], id: string): TargetRef => ({
  kind,
  id: id as Uuid,
  expected_revision: null,
});
const mutating = (kind: TargetRef["kind"], id: string, revision: number): TargetRef => ({
  kind,
  id: id as Uuid,
  expected_revision: revision,
});

export function envelope(
  who: Identity,
  name: OperationName,
  payload: unknown,
  targets: TargetRef[],
): OperationEnvelope {
  const operationId = newId();
  return {
    operation_id: operationId,
    workspace_id: who.workspaceId as Uuid,
    name,
    actor: { kind: "human", id: who.principalId as Uuid, job_id: null },
    on_behalf_of: who.principalId as Uuid,
    authz_context: {
      action: ACTION[name] ?? "apply",
      policy_ref: null,
      approval_id: null,
      grant_ref: null,
    },
    targets,
    causation: { job_id: null, operation_id: null },
    // Fixed when the envelope is cut, so a resend of this envelope is an idempotent retry.
    idempotency_key: `web-${name}-${operationId}`,
    lease: null,
    payload,
  };
}

export interface AnchorFields {
  exact_quote: string;
  prefix?: string;
  suffix?: string;
}

export function createExcerpt(who: Identity, snapshotId: string, anchor: AnchorFields) {
  const excerptId = newId();
  return {
    excerptId,
    envelope: envelope(
      who,
      "CreateExcerpt",
      { excerpt_id: excerptId, snapshot_id: snapshotId, ...anchor },
      [creating("Excerpt", excerptId)],
    ),
  };
}

export function createClaim(who: Identity, text: string) {
  const claimId = newId();
  const revisionId = newId();
  return {
    claimId,
    envelope: envelope(
      who,
      "CreateClaim",
      { claim_id: claimId, claim_revision_id: revisionId, text, scope: "all" },
      [creating("Claim", claimId), creating("ClaimRevision", revisionId)],
    ),
  };
}

/** Reword (EV-05): `observedRevision` is the claim head the human was looking at. */
export function reviseClaim(
  who: Identity,
  claimId: string,
  observedRevision: number,
  text: string,
) {
  const revisionId = newId();
  return envelope(
    who,
    "ReviseClaim",
    { claim_id: claimId, claim_revision_id: revisionId, text, scope: "all" },
    [mutating("Claim", claimId, observedRevision), creating("ClaimRevision", revisionId)],
  );
}

/**
 * Binds one evidence ref (an excerpt) to one claim revision (INV-27). This is an explicit
 * operation: a drawn connector never becomes a relationship by itself (WB-09).
 */
export function createRelationship(
  who: Identity,
  input: {
    excerptId: string;
    claimId: string;
    claimRevision: number;
    type: "supports" | "challenges" | "qualifies" | "contextualizes";
    explanation: string;
  },
) {
  const relationshipId = newId();
  return {
    relationshipId,
    envelope: envelope(
      who,
      "CreateEvidenceRelationship",
      {
        relationship_id: relationshipId,
        evidence_ref: { kind: "Excerpt", id: input.excerptId },
        claim_ref: { id: input.claimId, revision: input.claimRevision },
        type: input.type,
        explanation: input.explanation,
        extraction_method: { tag: "manual" },
      },
      [
        creating("EvidenceRelationship", relationshipId),
        mutating("Claim", input.claimId, input.claimRevision),
      ],
    ),
  };
}

/** The only writer of review state is a human RecordReview (INV-18, T14). */
export function recordReview(
  who: Identity,
  input: {
    relationshipId: string;
    relationshipRevision: number;
    judgment: "reviewed" | "rejected" | "changes_requested";
    comment?: string;
  },
) {
  const reviewId = newId();
  return envelope(
    who,
    "RecordReview",
    {
      review_id: reviewId,
      target: {
        kind: "EvidenceRelationship",
        id: input.relationshipId,
        revision: input.relationshipRevision,
      },
      judgment: input.judgment,
      ...(input.comment ? { comment: input.comment } : {}),
    },
    [
      creating("Review", reviewId),
      mutating("EvidenceRelationship", input.relationshipId, input.relationshipRevision),
    ],
  );
}

/**
 * Human statement that a flagged relationship was assessed against `assessedRevision` of the
 * claim. The relationship and claim targets carry the heads the human observed, so a reword
 * landing in between conflicts instead of being silently covered. Never a Review.
 */
export function assessRelationship(
  who: Identity,
  input: {
    relationshipId: string;
    relationshipHead: number;
    claimId: string;
    claimHead: number;
    assessedRevision: number;
  },
) {
  return envelope(
    who,
    "AssessRelationship",
    {
      relationship_id: input.relationshipId,
      assessed_claim_ref: { id: input.claimId, revision: input.assessedRevision },
      comment: null,
    },
    [
      mutating("EvidenceRelationship", input.relationshipId, input.relationshipHead),
      mutating("Claim", input.claimId, input.claimHead),
    ],
  );
}

export function createBoard(who: Identity, title: string) {
  const boardId = newId();
  return {
    boardId,
    envelope: envelope(who, "CreateBoard", { board_id: boardId, title }, [
      creating("Board", boardId),
    ]),
  };
}
