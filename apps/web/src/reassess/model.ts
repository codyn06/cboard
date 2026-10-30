import type { AssessmentOutcome, Receipt } from "@cboard/contracts";
import type {
  AssessmentState,
  Rec,
  RelationshipContent,
  RelationshipRevision,
  ReviewContent,
  ReviewStatus,
} from "../lib/model.js";
import { reviewLabel } from "../lib/labels.js";

/**
 * Reassessment (EV-05, INV-27, T6). Two separate facts about a relationship are kept apart here:
 *  - review state: written only by a human RecordReview, and bound to the relationship revision
 *    it judged, hence to the claim revision that revision was bound to at that time;
 *  - assessment state: set to needs_reassessment by ReviseClaim and cleared only by a human
 *    AssessRelationship against the CURRENT claim revision.
 * A review never covers a later claim revision, and RecordReview never clears the flag.
 */

export interface ReviewBinding {
  reviewId: string;
  judgment: ReviewContent["judgment"];
  /** The relationship revision the reviewer judged. */
  relationshipRevision: number;
  /** The claim revision that relationship revision was bound to; null if history is missing. */
  boundClaimRevision: number | null;
  /** True only while the claim head is still the revision the review was bound to. */
  coversCurrentClaim: boolean;
  /** The relationship revision this review produced (it set review_status there). */
  recordedRevision: number;
  /**
   * True only while that is still the relationship head: any later revision (a reword flag, a
   * reassessment, another review) makes this review HISTORICAL, never a review of the head.
   */
  isCurrent: boolean;
}

export interface RelationshipState {
  relationshipId: string;
  /** Head revision of the relationship record: the precondition for the next write. */
  relationshipHead: number;
  claimId: string;
  /** Head revision of the claim: the "current" revision. */
  claimHead: number;
  /** The claim revision the relationship head is bound to. */
  boundClaimRevision: number;
  assessmentState: AssessmentState;
  needsReassessment: boolean;
  /**
   * True when an earlier revision was bound to an older claim revision than the head is, so a
   * human recorded a historical assessment (AssessRelationship against a non-current revision).
   */
  assessedHistorically: boolean;
  reviewStatus: ReviewStatus;
  reviews: ReviewBinding[];
}

export function relationshipState(
  relationship: Rec<RelationshipContent>,
  claimHead: number,
  history: readonly RelationshipRevision[],
  reviews: readonly Rec<ReviewContent>[],
): RelationshipState {
  const claimAt = (revision: number): number | null =>
    history.find((h) => h.revision === revision)?.content.claim_ref.revision ?? null;
  const bindings = reviews
    .filter((r) => r.content.target.id === relationship.id)
    .map((r): ReviewBinding => {
      const bound = claimAt(r.content.target.revision);
      const recordedRevision =
        history.find((h) => h.content.review_ids.includes(r.id))?.revision ??
        r.content.target.revision + 1;
      return {
        reviewId: r.id,
        judgment: r.content.judgment,
        relationshipRevision: r.content.target.revision,
        boundClaimRevision: bound,
        coversCurrentClaim: bound !== null && bound === claimHead,
        recordedRevision,
        isCurrent: recordedRevision === relationship.revision,
      };
    })
    .sort((a, b) => a.relationshipRevision - b.relationshipRevision);
  return {
    relationshipId: relationship.id,
    relationshipHead: relationship.revision,
    claimId: relationship.content.claim_ref.id,
    claimHead,
    boundClaimRevision: relationship.content.claim_ref.revision,
    assessmentState: relationship.content.assessment_state,
    needsReassessment: relationship.content.assessment_state === "needs_reassessment",
    assessedHistorically:
      relationship.content.assessment_state === "needs_reassessment" &&
      history.some((h) => h.content.claim_ref.revision < relationship.content.claim_ref.revision),
    reviewStatus: relationship.content.review_status,
    reviews: bindings,
  };
}

/**
 * Review status as shown next to the relationship head (INV-27, INV-30). The stored review_status
 * is copied forward by later revisions, so it is only reported as a current review when a review
 * actually produced the head revision. Otherwise the review is named as earlier and not covering
 * the head, with the new review it needs.
 */
export function reviewSummary(state: RelationshipState): {
  text: string;
  historical: boolean;
} {
  const latest = state.reviews[state.reviews.length - 1];
  if (!latest || state.reviewStatus === "unreviewed") {
    return { text: "Unreviewed by a human", historical: false };
  }
  if (latest.isCurrent && !state.needsReassessment && latest.coversCurrentClaim) {
    return { text: reviewLabel(state.reviewStatus), historical: false };
  }
  if (latest.isCurrent) {
    const bound =
      latest.boundClaimRevision === null
        ? "an unknown claim revision"
        : `claim revision ${String(latest.boundClaimRevision)}`;
    return {
      text: `Reviewed ("${latest.judgment}") against ${bound}, not the current claim revision ${String(state.claimHead)}. It does not establish current support${state.needsReassessment ? " and the relationship still needs reassessment" : ""}.`,
      historical: true,
    };
  }
  return {
    text: `Reviewed at earlier revision ${String(latest.relationshipRevision)} ("${latest.judgment}") - not reviewed at current revision ${String(state.relationshipHead)}; needs new review. It is a historical judgment, not a review of this revision.`,
    historical: true,
  };
}

/** One review row: its judgment, what it was bound to, and whether it covers the head. */
export function reviewRowText(r: ReviewBinding, state: RelationshipState): string {
  const judged = `Review "${r.judgment}" of relationship revision ${String(r.relationshipRevision)}, bound to claim revision ${r.boundClaimRevision === null ? "unknown" : String(r.boundClaimRevision)}.`;
  if (r.isCurrent && !r.coversCurrentClaim) {
    return `${judged} Current review of relationship revision ${String(state.relationshipHead)}. Does not cover current claim revision ${String(state.claimHead)}; reassessment is still required.`;
  }
  if (r.isCurrent) {
    return `${judged} Current review of relationship revision ${String(state.relationshipHead)}.`;
  }
  return `${judged} HISTORICAL: not a review of the current relationship revision ${String(state.relationshipHead)} or of claim revision ${String(state.claimHead)}.`;
}

/**
 * Claim revisions a human may assess against, newest (current) first: strictly newer than the
 * revision the relationship is bound to, up to the head. Others are rejected by AssessRelationship.
 */
export function revisionChoices(boundClaimRevision: number, claimHead: number): number[] {
  const lowest = Math.min(boundClaimRevision + 1, claimHead);
  return Array.from({ length: claimHead - lowest + 1 }, (_, i) => claimHead - i);
}

export function assessmentOf(receipt: Receipt): AssessmentOutcome | null {
  return receipt.outcome === "ACCEPTED" ? (receipt.assessment ?? null) : null;
}

export interface AssessmentView {
  kind: AssessmentOutcome["kind"];
  /** Whether needs_reassessment was cleared by this assessment. */
  cleared: boolean;
  text: string;
}

export function describeAssessment(outcome: AssessmentOutcome): AssessmentView {
  if (outcome.kind === "assessed_current") {
    return {
      kind: outcome.kind,
      cleared: true,
      text: `Assessed current: assessed against claim revision ${String(outcome.assessed_claim_revision)}, which is the current revision. The relationship is rebound to it and the flag is cleared. Earlier reviews stay bound to the revision they judged.`,
    };
  }
  return {
    kind: outcome.kind,
    cleared: false,
    text: `Assessed historical: recorded against claim revision ${String(outcome.assessed_claim_revision)} (relationship revision ${String(outcome.relationship_revision)}), but the claim is now at revision ${String(outcome.claim_head_revision)}. The relationship is still flagged for reassessment against the current revision. This does not establish current support and is not a review.`,
  };
}
