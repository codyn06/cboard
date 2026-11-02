import { newId, type Uuid } from "@cboard/contracts";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { assessEnvelope, reviewEnvelope, reviseClaimEnvelope } from "./evidence-helpers.js";
import { World } from "./harness.js";

let w: World;
beforeEach(async () => {
  w = await World.create();
});
afterEach(async () => {
  await w.close();
});

const TEXT = "Aspirin reduces fever. Aspirin reduces pain.";

/** Human-authored chain: source snapshot -> anchored excerpt -> claim -> relationship. */
async function humanChain() {
  const { snapshotId } = await w.addSource(TEXT);
  const excerpt = w.excerptEnvelope(snapshotId, "Aspirin reduces fever");
  await w.ok(excerpt.envelope);
  const claim = w.claimEnvelope("Aspirin helps");
  await w.ok(claim.envelope);
  const rel = w.relationshipEnvelope(excerpt.excerptId, claim.claimId, 1);
  await w.ok(rel.envelope);
  return { snapshotId, excerptId: excerpt.excerptId, claimId: claim.claimId, rel };
}

describe("human evidence loop (EV-05, INV-27, INV-18, T6, T14)", () => {
  it("T6_loop_end_to_end: reword flags the relationship; a human binds a new relationship to the new revision and reviews it", async () => {
    const chain = await humanChain();
    const relId = chain.rel.relationshipId;
    const excerpt = await w.head("Excerpt", chain.excerptId);
    expect(excerpt.content["anchor_state"]).toBe("resolved");
    expect(excerpt.content["start_offset"]).toBe(0);
    const first = await w.head("EvidenceRelationship", relId);
    expect(first.content).toMatchObject({
      type: "supports",
      review_status: "unreviewed",
      assessment_state: "current",
      claim_ref: { id: chain.claimId, revision: 1 },
    });

    // Reword (EV-05): the old-revision relationship is flagged, never reviewed by the system.
    await w.ok(reviseClaimEnvelope(w, chain.claimId, 1, "Aspirin helps fever").envelope);
    const flagged = await w.head("EvidenceRelationship", relId);
    expect(flagged.revision).toBe(2);
    expect(flagged.content["assessment_state"]).toBe("needs_reassessment");
    expect(flagged.content["review_status"]).toBe("unreviewed");
    expect(flagged.content["claim_ref"]).toEqual({ id: chain.claimId, revision: 1 });

    // A stale claim_ref cannot be bound any more (INV-27).
    const stale = w.relationshipEnvelope(chain.excerptId, chain.claimId, 1);
    expect(await w.call(stale.envelope)).toMatchObject({
      outcome: "CONFLICTED",
      reason_code: "STALE_PRECONDITION",
    });

    // A human can also bind a brand-new relationship to the current revision. This is a different
    // path from AssessRelationship, which re-binds the existing flagged relationship (see below).
    const reassessed = w.relationshipEnvelope(chain.excerptId, chain.claimId, 2);
    await w.ok(reassessed.envelope);
    const fresh = await w.head("EvidenceRelationship", reassessed.relationshipId);
    expect(fresh.content).toMatchObject({
      assessment_state: "current",
      review_status: "unreviewed",
      claim_ref: { id: chain.claimId, revision: 2 },
    });

    // Only a human RecordReview sets review state on it.
    const reviews = await w.revisions("Review");
    await w.ok(reviewEnvelope(w, reassessed.relationshipId, 1).envelope);
    const reviewed = await w.head("EvidenceRelationship", reassessed.relationshipId);
    expect(reviewed.content["review_status"]).toBe("reviewed");
    expect(reviewed.content["assessment_state"]).toBe("current");
    expect(await w.revisions("Review")).toBe(reviews + 1);

    // The flagged original is untouched by reviewing its replacement.
    const original = await w.head("EvidenceRelationship", relId);
    expect(original.revision).toBe(2);
    expect(original.content["assessment_state"]).toBe("needs_reassessment");
    expect(original.content["review_status"]).toBe("unreviewed");
  });

  it("T6_review_does_not_clear_assessment_flag: RecordReview never writes assessment_state; only AssessRelationship does", async () => {
    const chain = await humanChain();
    const relId = chain.rel.relationshipId;
    await w.ok(reviseClaimEnvelope(w, chain.claimId, 1, "Aspirin helps fever").envelope);
    await w.ok(reviewEnvelope(w, relId, 2, { judgment: "changes_requested" }).envelope);
    const head = await w.head("EvidenceRelationship", relId);
    expect(head.content["review_status"]).toBe("changes_requested");
    expect(head.content["assessment_state"]).toBe("needs_reassessment");
  });

  it("T6_review_stale_revision_conflicted: reviewing the pre-flag revision writes nothing", async () => {
    const chain = await humanChain();
    const relId = chain.rel.relationshipId;
    await w.ok(reviseClaimEnvelope(w, chain.claimId, 1, "Aspirin helps fever").envelope);
    const reviews = await w.revisions("Review");
    const receipt = await w.call(reviewEnvelope(w, relId, 1).envelope);
    expect(receipt).toMatchObject({ outcome: "CONFLICTED", reason_code: "STALE_PRECONDITION" });
    expect(await w.revisions("Review")).toBe(reviews);
    expect((await w.head("EvidenceRelationship", relId)).content["review_status"]).toBe(
      "unreviewed",
    );
  });
});

describe("AssessRelationship (INV-27, INV-18, T6, T14)", () => {
  /** Chain with one review at revision 1, then a reword that flags the relationship. */
  async function flaggedAfterReview() {
    const chain = await humanChain();
    const relId = chain.rel.relationshipId;
    await w.ok(reviewEnvelope(w, relId, 1).envelope);
    await w.ok(reviseClaimEnvelope(w, chain.claimId, 1, "Aspirin helps fever").envelope);
    const flagged = await w.head("EvidenceRelationship", relId);
    return { ...chain, relId, flagged };
  }

  async function history(relId: Uuid, upTo: number) {
    const rows: Record<string, unknown>[] = [];
    for (let r = 1; r <= upTo; r++) rows.push(await w.revision("EvidenceRelationship", relId, r));
    return JSON.stringify(rows);
  }

  it("T6_assess_current_clears_flag: appends revision n+1 rebound to the claim head; reviews and history untouched", async () => {
    const c = await flaggedAfterReview();
    expect(c.flagged.content["assessment_state"]).toBe("needs_reassessment");
    expect(c.flagged.content["review_status"]).toBe("reviewed");
    const reviews = await w.revisions("Review");
    const before = await history(c.relId, c.flagged.revision);
    const receipt = await w.ok(
      assessEnvelope(w, c.relId, c.claimId, {
        relationship: c.flagged.revision,
        claim: 2,
        assessed: 2,
      }),
    );
    expect(receipt.assessment).toEqual({
      kind: "assessed_current",
      relationship_id: c.relId,
      relationship_revision: c.flagged.revision + 1,
      assessed_claim_revision: 2,
    });
    const head = await w.head("EvidenceRelationship", c.relId);
    expect(head.revision).toBe(c.flagged.revision + 1);
    expect(head.content).toMatchObject({
      assessment_state: "current",
      claim_ref: { id: c.claimId, revision: 2 },
      review_status: c.flagged.content["review_status"],
      review_ids: c.flagged.content["review_ids"],
    });
    // INV-27: no Review is created or rewritten; earlier revisions keep their original bindings.
    expect(await w.revisions("Review")).toBe(reviews);
    expect(await history(c.relId, c.flagged.revision)).toBe(before);
  });

  it("T6_assess_historical_keeps_flag: appends a revision bound to the assessed claim revision, flag and reviews untouched", async () => {
    const c = await flaggedAfterReview();
    await w.ok(reviseClaimEnvelope(w, c.claimId, 2, "Aspirin helps fever a lot").envelope);
    const reviews = await w.revisions("Review");
    const before = await history(c.relId, c.flagged.revision);
    const receipt = await w.ok(
      assessEnvelope(w, c.relId, c.claimId, {
        relationship: c.flagged.revision,
        claim: 3,
        assessed: 2,
      }),
    );
    expect(receipt.assessment).toEqual({
      kind: "assessed_historical",
      relationship_id: c.relId,
      relationship_revision: c.flagged.revision + 1,
      assessed_claim_revision: 2,
      claim_head_revision: 3,
    });
    const head = await w.head("EvidenceRelationship", c.relId);
    expect(head.revision).toBe(c.flagged.revision + 1);
    expect(head.content).toMatchObject({
      assessment_state: "needs_reassessment",
      claim_ref: { id: c.claimId, revision: 2 },
      review_status: c.flagged.content["review_status"],
      review_ids: c.flagged.content["review_ids"],
    });
    // INV-18/INV-27: no Review created; earlier revisions and their bindings are unchanged.
    expect(await w.revisions("Review")).toBe(reviews);
    expect(await history(c.relId, c.flagged.revision)).toBe(before);
  });

  it("T6_assess_historical_then_current: a historical assessment, refused repeats, then a current one clears the flag", async () => {
    const c = await flaggedAfterReview();
    await w.ok(reviseClaimEnvelope(w, c.claimId, 2, "Aspirin helps fever a lot").envelope);
    let rev = c.flagged.revision;
    // Historical against 2 (newer than the bound revision 1) is the only legitimate historical step.
    for (const assessed of [2]) {
      const receipt = await w.ok(
        assessEnvelope(w, c.relId, c.claimId, { relationship: rev, claim: 3, assessed }),
      );
      rev += 1;
      expect(receipt.assessment).toMatchObject({
        kind: "assessed_historical",
        relationship_revision: rev,
        assessed_claim_revision: assessed,
      });
      expect((await w.head("EvidenceRelationship", c.relId)).content).toMatchObject({
        assessment_state: "needs_reassessment",
        claim_ref: { revision: assessed },
      });
    }
    // Rebinding backwards or re-assessing the same revision is refused and writes nothing.
    const versions = await w.revisions("EvidenceRelationship");
    for (const assessed of [1, 2]) {
      expect(
        await w.call(
          assessEnvelope(w, c.relId, c.claimId, { relationship: rev, claim: 3, assessed }),
        ),
      ).toMatchObject({ outcome: "REJECTED", reason_code: "STRUCTURAL_VIOLATION" });
    }
    expect(await w.revisions("EvidenceRelationship")).toBe(versions);
    // The current assessment still works from a historically bound head.
    await w.ok(assessEnvelope(w, c.relId, c.claimId, { relationship: rev, claim: 3, assessed: 3 }));
    expect((await w.head("EvidenceRelationship", c.relId)).content).toMatchObject({
      assessment_state: "current",
      claim_ref: { revision: 3 },
      review_status: "reviewed",
    });
  });

  it("T6_assess_historical_stale_relationship_conflicts: the pre-assessment head writes nothing", async () => {
    const c = await flaggedAfterReview();
    await w.ok(reviseClaimEnvelope(w, c.claimId, 2, "Aspirin helps fever a lot").envelope);
    await w.ok(
      assessEnvelope(w, c.relId, c.claimId, {
        relationship: c.flagged.revision,
        claim: 3,
        assessed: 2,
      }),
    );
    const versions = await w.revisions("EvidenceRelationship");
    expect(
      await w.call(
        assessEnvelope(w, c.relId, c.claimId, {
          relationship: c.flagged.revision,
          claim: 3,
          assessed: 2,
        }),
      ),
    ).toMatchObject({ outcome: "CONFLICTED", reason_code: "STALE_PRECONDITION" });
    expect(await w.revisions("EvidenceRelationship")).toBe(versions);
  });

  it("T6_reword_after_historical_assessment_keeps_flag: a later reword does not clear or duplicate it", async () => {
    const c = await flaggedAfterReview();
    await w.ok(reviseClaimEnvelope(w, c.claimId, 2, "Aspirin helps fever a lot").envelope);
    await w.ok(
      assessEnvelope(w, c.relId, c.claimId, {
        relationship: c.flagged.revision,
        claim: 3,
        assessed: 2,
      }),
    );
    await w.ok(reviseClaimEnvelope(w, c.claimId, 3, "Aspirin helps fever a lot more").envelope);
    const head = await w.head("EvidenceRelationship", c.relId);
    expect(head.content).toMatchObject({
      assessment_state: "needs_reassessment",
      claim_ref: { revision: 2 },
    });
  });

  it("T6_assess_rejections: an unflagged relationship or a future claim revision is rejected without writes", async () => {
    const chain = await humanChain();
    const relId = chain.rel.relationshipId;
    const versions = await w.revisions("EvidenceRelationship");
    expect(
      await w.call(
        assessEnvelope(w, relId, chain.claimId, { relationship: 1, claim: 1, assessed: 1 }),
      ),
    ).toMatchObject({ outcome: "REJECTED", reason_code: "STRUCTURAL_VIOLATION" });
    await w.ok(reviseClaimEnvelope(w, chain.claimId, 1, "Aspirin helps fever").envelope);
    const afterReword = await w.revisions("EvidenceRelationship");
    expect(afterReword).toBe(versions + 1);
    expect(
      await w.call(
        assessEnvelope(w, relId, chain.claimId, { relationship: 2, claim: 2, assessed: 3 }),
      ),
    ).toMatchObject({ outcome: "REJECTED", reason_code: "STRUCTURAL_VIOLATION" });
    expect(await w.revisions("EvidenceRelationship")).toBe(afterReword);
  });

  it("T6_assess_is_not_review: RecordReview leaves the flag; assessing creates no Review", async () => {
    const c = await flaggedAfterReview();
    await w.ok(reviewEnvelope(w, c.relId, c.flagged.revision, { judgment: "reviewed" }).envelope);
    const afterReview = await w.head("EvidenceRelationship", c.relId);
    expect(afterReview.content["assessment_state"]).toBe("needs_reassessment");
    const reviews = await w.revisions("Review");
    await w.ok(
      assessEnvelope(w, c.relId, c.claimId, {
        relationship: afterReview.revision,
        claim: 2,
        assessed: 2,
      }),
    );
    expect(await w.revisions("Review")).toBe(reviews);
    const head = await w.head("EvidenceRelationship", c.relId);
    expect(head.content["assessment_state"]).toBe("current");
    expect(head.content["review_status"]).toBe(afterReview.content["review_status"]);
    expect(head.content["review_ids"]).toEqual(afterReview.content["review_ids"]);
  });

  it("T14_assess_agent_and_nonmember_refused: no writes", async () => {
    const c = await flaggedAfterReview();
    const versions = await w.revisions("EvidenceRelationship");
    const heads = { relationship: c.flagged.revision, claim: 2, assessed: 2 };
    expect(
      await w.call(assessEnvelope(w, c.relId, c.claimId, heads, { actor: w.agent })),
    ).toMatchObject({ outcome: "REJECTED", reason_code: "AUTHORIZATION_DENIED" });
    const outsider = { kind: "human" as const, id: newId(), job_id: null };
    const forged = {
      ...assessEnvelope(w, c.relId, c.claimId, heads, { actor: outsider }),
      on_behalf_of: outsider.id,
    };
    expect((await w.call(forged)).outcome).toBe("REJECTED");
    expect(await w.revisions("EvidenceRelationship")).toBe(versions);
    expect((await w.head("EvidenceRelationship", c.relId)).content["assessment_state"]).toBe(
      "needs_reassessment",
    );
  });

  it("T6_assess_idempotent_retry_replays: the same key returns the stored receipt and writes once", async () => {
    const c = await flaggedAfterReview();
    const envelope = assessEnvelope(
      w,
      c.relId,
      c.claimId,
      { relationship: c.flagged.revision, claim: 2, assessed: 2 },
      { key: "assess-once" },
    );
    const first = await w.ok(envelope);
    const versions = await w.revisions("EvidenceRelationship");
    expect(await w.call(envelope)).toEqual(first);
    expect(await w.revisions("EvidenceRelationship")).toBe(versions);
  });

  it("T6_assess_stale_expected_revisions_conflict: a stale relationship or claim head writes nothing", async () => {
    const c = await flaggedAfterReview();
    const versions = await w.revisions("EvidenceRelationship");
    expect(
      await w.call(
        assessEnvelope(w, c.relId, c.claimId, {
          relationship: c.flagged.revision - 1,
          claim: 2,
          assessed: 2,
        }),
      ),
    ).toMatchObject({ outcome: "CONFLICTED", reason_code: "STALE_PRECONDITION" });
    expect(
      await w.call(
        assessEnvelope(w, c.relId, c.claimId, {
          relationship: c.flagged.revision,
          claim: 1,
          assessed: 1,
        }),
      ),
    ).toMatchObject({ outcome: "CONFLICTED", reason_code: "STALE_PRECONDITION" });
    expect(await w.revisions("EvidenceRelationship")).toBe(versions);
  });

  it("T6_assess_loses_ordered_race_to_reviseclaim: a reword landing before the recheck conflicts and keeps the flag", async () => {
    const c = await flaggedAfterReview();
    const versions = await w.revisions("EvidenceRelationship");
    let raced = false;
    w.useHooks({
      beforeRecheck: async (name) => {
        if (name === "AssessRelationship" && !raced) {
          raced = true;
          await w.ok(reviseClaimEnvelope(w, c.claimId, 2, "Aspirin helps fever again").envelope);
        }
      },
    });
    const receipt = await w.call(
      assessEnvelope(w, c.relId, c.claimId, {
        relationship: c.flagged.revision,
        claim: 2,
        assessed: 2,
      }),
    );
    expect(raced).toBe(true);
    expect(receipt).toMatchObject({ outcome: "CONFLICTED", reason_code: "STALE_PRECONDITION" });
    expect(await w.revisions("EvidenceRelationship")).toBe(versions);
    expect((await w.head("EvidenceRelationship", c.relId)).content["assessment_state"]).toBe(
      "needs_reassessment",
    );
  });

  it("T6_assess_concurrent_reviseclaim_never_leaves_stale_current: both serialization orders end consistent", async () => {
    const c = await flaggedAfterReview();
    const [assessed, revised] = await Promise.all([
      w.call(
        assessEnvelope(w, c.relId, c.claimId, {
          relationship: c.flagged.revision,
          claim: 2,
          assessed: 2,
        }),
      ),
      w.call(reviseClaimEnvelope(w, c.claimId, 2, "Aspirin helps fever concurrently").envelope),
    ]);
    expect(revised.outcome).toBe("ACCEPTED");
    expect(["ACCEPTED", "CONFLICTED"]).toContain(assessed.outcome);
    const rel = await w.head("EvidenceRelationship", c.relId);
    const claim = await w.head("Claim", c.claimId);
    expect(claim.content["current_revision"]).toBe(3);
    // The assessment targeted claim revision 2, which is superseded at the final head (3), so the
    // final state can only be needs_reassessment; a "current" state would need claim_ref at 3.
    const claimRef = rel.content["claim_ref"] as { revision: number };
    if (rel.content["assessment_state"] !== "needs_reassessment") {
      expect(claimRef.revision).toBe(3);
    }
    // Assess first: the later reword re-flags it. Reword first: assess conflicts. Never "current"
    // while bound to a superseded claim revision (INV-27).
    expect(rel.content["assessment_state"]).toBe("needs_reassessment");
  });
});

describe("only a human sets review state (INV-18, INV-9, T14)", () => {
  it("T14_agent_review_denied_at_every_revision: no Review row and no status change", async () => {
    const chain = await humanChain();
    const relId = chain.rel.relationshipId;
    const reviews = await w.revisions("Review");
    expect(await w.call(reviewEnvelope(w, relId, 1, { actor: w.agent }).envelope)).toMatchObject({
      outcome: "REJECTED",
      reason_code: "AUTHORIZATION_DENIED",
    });
    await w.ok(reviseClaimEnvelope(w, chain.claimId, 1, "Aspirin helps fever").envelope);
    expect(await w.call(reviewEnvelope(w, relId, 2, { actor: w.agent }).envelope)).toMatchObject({
      outcome: "REJECTED",
      reason_code: "AUTHORIZATION_DENIED",
    });
    expect(await w.revisions("Review")).toBe(reviews);
    expect((await w.head("EvidenceRelationship", relId)).content["review_status"]).toBe(
      "unreviewed",
    );
  });

  it("INV18_approval_is_not_review: approving and applying a proposal leaves relationships unreviewed", async () => {
    const agent = w.agent;
    const { snapshotId } = await w.addSource(TEXT);
    const excerpt = w.excerptEnvelope(snapshotId, "Aspirin reduces fever", {}, agent);
    const claim = w.claimEnvelope("Aspirin helps", agent);
    const rel = w.relationshipEnvelope(excerpt.excerptId, claim.claimId, 1, agent);
    const proposalId = newId();
    const ops = [excerpt.envelope, claim.envelope, rel.envelope];
    await w.ok(
      w.proposalEnvelope(
        proposalId,
        [
          { envelope: excerpt.envelope },
          { envelope: claim.envelope },
          {
            envelope: rel.envelope,
            depends_on: [excerpt.envelope.operation_id, claim.envelope.operation_id],
          },
        ],
        { actor: agent },
      ),
    );
    const digest = await w.digestOf(proposalId);
    const opIds = ops.map((e) => e.operation_id);

    // INV-30: the stored structural report is well-formedness only, not a verdict on content.
    const proposal = await w.head("Proposal", proposalId);
    const report = proposal.content["validation_report"] as Record<string, unknown>;
    expect(Object.keys(report).sort()).toEqual(["conforms", "results", "shapes_revision"]);
    expect(proposal.content["review_status"]).toBeUndefined();

    const approval = w.approveEnvelope(proposalId, 1, { patch_digest: digest, opIds });
    await w.ok(approval.envelope);
    await w.ok(w.manualApplyEnvelope(proposalId, 2, digest, opIds, approval.approvalId));

    const head = await w.head("EvidenceRelationship", rel.relationshipId);
    expect(head.content["review_status"]).toBe("unreviewed");
    expect(head.content["review_ids"]).toEqual([]);
    expect(await w.revisions("Review")).toBe(0);
    expect(await w.revisions("Approval")).toBe(1);

    // Only a human review changes the status afterwards.
    const relId: Uuid = rel.relationshipId;
    await w.ok(reviewEnvelope(w, relId, 1).envelope);
    expect((await w.head("EvidenceRelationship", relId)).content["review_status"]).toBe("reviewed");
    expect(await w.revisions("Review")).toBe(1);
  });

  it("INV30_structural_pass_not_verification: an absent quote is stored unresolved and cannot support a relationship", async () => {
    const { snapshotId } = await w.addSource(TEXT);
    const excerpt = w.excerptEnvelope(snapshotId, "Aspirin cures cancer");
    await w.ok(excerpt.envelope);
    expect((await w.head("Excerpt", excerpt.excerptId)).content["anchor_state"]).toBe("unresolved");
    const claim = w.claimEnvelope("Aspirin helps");
    await w.ok(claim.envelope);
    const rel = w.relationshipEnvelope(excerpt.excerptId, claim.claimId, 1);
    expect(await w.call(rel.envelope)).toMatchObject({
      outcome: "REJECTED",
      reason_code: "STRUCTURAL_VIOLATION",
    });
  });
});
