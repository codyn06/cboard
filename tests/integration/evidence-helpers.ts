import { newId, type Uuid } from "@cboard/contracts";
import { World, creating, mutating, type Actor } from "./harness.js";

export type Judgment = "reviewed" | "rejected" | "changes_requested";

/** RecordReview envelope for one EvidenceRelationship head (INV-18: authority is the actor). */
export function reviewEnvelope(
  w: World,
  relationshipId: Uuid,
  revision: number,
  options: { actor?: Actor; judgment?: Judgment } = {},
) {
  const reviewId = newId();
  return {
    reviewId,
    envelope: w.envelope(
      "RecordReview",
      {
        review_id: reviewId,
        target: { kind: "EvidenceRelationship", id: relationshipId, revision },
        judgment: options.judgment ?? "reviewed",
      },
      {
        ...(options.actor ? { actor: options.actor } : {}),
        targets: [
          creating(reviewId, "Review"),
          mutating(relationshipId, "EvidenceRelationship", revision),
        ],
      },
    ),
  };
}

/** ReviseClaim envelope moving a claim from `fromRevision` to the next one (EV-05). */
export function reviseClaimEnvelope(w: World, claimId: Uuid, fromRevision: number, text: string) {
  const claimRevisionId = newId();
  return {
    claimRevisionId,
    envelope: w.envelope(
      "ReviseClaim",
      { claim_id: claimId, claim_revision_id: claimRevisionId, text, scope: "all" },
      {
        targets: [
          mutating(claimId, "Claim", fromRevision),
          creating(claimRevisionId, "ClaimRevision"),
        ],
      },
    ),
  };
}

/**
 * AssessRelationship envelope (INV-27, INV-18): `relationship` and `claim` are the observed record
 * heads; `assessed` is the claim revision the human assessed against.
 */
export function assessEnvelope(
  w: World,
  relationshipId: Uuid,
  claimId: Uuid,
  heads: { relationship: number; claim: number; assessed: number },
  options: { actor?: Actor; key?: string } = {},
) {
  return w.envelope(
    "AssessRelationship",
    {
      relationship_id: relationshipId,
      assessed_claim_ref: { id: claimId, revision: heads.assessed },
      comment: null,
    },
    {
      ...(options.actor ? { actor: options.actor } : {}),
      ...(options.key ? { key: options.key } : {}),
      targets: [
        mutating(relationshipId, "EvidenceRelationship", heads.relationship),
        mutating(claimId, "Claim", heads.claim),
      ],
    },
  );
}
