import { newId, type Uuid } from "@cboard/contracts";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { World, creating, mutating } from "./harness.js";

let w: World;
beforeEach(async () => {
  w = await World.create();
});
afterEach(async () => {
  await w.close();
});

const operations = (): Promise<number> =>
  w.count(`SELECT count(*) AS n FROM operations WHERE workspace_id = $1`, [w.workspace]);

async function approved(text = "Manual claim") {
  const submitted = await w.submitClaimProposal(text);
  const digest = await w.digestOf(submitted.proposalId);
  const approval = w.approveEnvelope(submitted.proposalId, 1, {
    patch_digest: digest,
    opIds: [submitted.opId],
  });
  await w.ok(approval.envelope);
  return { ...submitted, digest, approvalId: approval.approvalId };
}

describe("Manual path", () => {
  it("SubmitProposal -> ApproveProposal -> ApplyProposal(Manual) applies with agent attribution", async () => {
    const p = await approved();
    expect(p.receipt).toMatchObject({ effect: "governance", proposal_state: "SUBMITTED" });
    expect(await w.graphRevisions()).toBe(0);

    const applied = await w.ok(
      w.manualApplyEnvelope(p.proposalId, 2, p.digest, [p.opId], p.approvalId),
    );
    expect(applied).toMatchObject({ effect: "active_graph", proposal_state: "APPLIED" });
    expect((await w.head("Proposal", p.proposalId)).content["state"]).toBe("APPLIED");
    const claim = await w.owner.query<{ created_by: unknown }>(
      `SELECT created_by FROM claims WHERE workspace_id = $1 AND id = $2`,
      [w.workspace, p.claim.claimId],
    );
    expect(claim.rows[0]?.created_by).toMatchObject({ kind: "agent", id: w.agent.id });
    expect(
      await w.count(
        `SELECT count(*) AS n FROM operations WHERE workspace_id = $1 AND parent_operation_id IS NOT NULL`,
        [w.workspace],
      ),
    ).toBeGreaterThan(0);
  });

  it("T15_INV9_agent_self_approval_denied: no Approval or Review is created", async () => {
    const submitted = await w.submitClaimProposal();
    const digest = await w.digestOf(submitted.proposalId);
    const approval = w.approveEnvelope(submitted.proposalId, 1, {
      patch_digest: digest,
      opIds: [submitted.opId],
    });
    const selfApproval = { ...approval.envelope, actor: w.agent };
    expect(await w.call(selfApproval)).toMatchObject({
      outcome: "REJECTED",
      reason_code: "AUTHORIZATION_DENIED",
    });
    expect(await w.revisions("Approval")).toBe(0);
    expect(await w.revisions("Review")).toBe(0);
    expect((await w.head("Proposal", submitted.proposalId)).content["state"]).toBe("SUBMITTED");
  });

  it("T15_authz_before_precondition: a denied ApproveProposal with a stale revision is AUTHORIZATION_DENIED", async () => {
    const submitted = await w.submitClaimProposal();
    const digest = await w.digestOf(submitted.proposalId);
    const approval = w.approveEnvelope(submitted.proposalId, 99, {
      patch_digest: digest,
      opIds: [submitted.opId],
    });
    expect(await w.call({ ...approval.envelope, actor: w.agent })).toMatchObject({
      outcome: "REJECTED",
      reason_code: "AUTHORIZATION_DENIED",
    });
  });

  it("T15b_manual_apply_human_only: an agent cannot execute Manual apply even with a valid approval", async () => {
    const p = await approved();
    const attempt = w.manualApplyEnvelope(
      p.proposalId,
      2,
      p.digest,
      [p.opId],
      p.approvalId,
      w.agent,
    );
    expect(await w.call({ ...attempt, actor: { ...w.agent } })).toMatchObject({
      outcome: "REJECTED",
      reason_code: "AUTHORIZATION_DENIED",
    });
    expect(await w.graphRevisions()).toBe(0);
    // Another human with apply permission may execute it.
    const other = await w.newHuman();
    await w.ok(w.manualApplyEnvelope(p.proposalId, 2, p.digest, [p.opId], p.approvalId, other));
  });

  it("T8_manual_cannot_bypass_service: agents and unapproved proposals cannot write the graph", async () => {
    const claim = w.claimEnvelope("direct", w.agent);
    expect(await w.call(claim.envelope)).toMatchObject({
      outcome: "REJECTED",
      reason_code: "AUTHORIZATION_DENIED",
    });
    const boardId = newId();
    expect(
      await w.call(
        w.envelope(
          "CreateBoard",
          { board_id: boardId, title: "b" },
          { actor: w.agent, targets: [creating(boardId, "Board")] },
        ),
      ),
    ).toMatchObject({ outcome: "REJECTED", reason_code: "AUTHORIZATION_DENIED" });

    const submitted = await w.submitClaimProposal();
    const digest = await w.digestOf(submitted.proposalId);
    const unapproved = w.manualApplyEnvelope(
      submitted.proposalId,
      1,
      digest,
      [submitted.opId],
      newId(),
    );
    expect(await w.call(unapproved)).toMatchObject({ outcome: "REJECTED" });
    expect(await w.graphRevisions()).toBe(0);
  });

  it("a patch carrying a non-allowlisted operation is BLOCKED and cannot be approved", async () => {
    const proposalId = newId();
    const review = w.envelope(
      "RecordReview",
      {
        review_id: newId(),
        target: { kind: "EvidenceRelationship", id: newId(), revision: 1 },
        judgment: "reviewed",
      },
      { actor: w.agent },
    );
    const receipt = await w.ok(w.proposalEnvelope(proposalId, [{ envelope: review }]));
    expect(receipt.proposal_state).toBe("BLOCKED");
    const digest = await w.digestOf(proposalId);
    const approval = w.approveEnvelope(proposalId, 1, {
      patch_digest: digest,
      opIds: [review.operation_id],
    });
    expect(await w.call(approval.envelope)).toMatchObject({ outcome: "REJECTED" });
  });

  it("RejectProposal sets REJECTED without deleting the patch", async () => {
    const submitted = await w.submitClaimProposal();
    await w.ok(
      w.envelope(
        "RejectProposal",
        { proposal_id: submitted.proposalId, proposal_revision: 1, reason: "not needed" },
        { targets: [mutating(submitted.proposalId, "Proposal", 1)] },
      ),
    );
    const head = await w.head("Proposal", submitted.proposalId);
    expect(head.content["state"]).toBe("REJECTED");
    expect((head.content["operations"] as unknown[]).length).toBe(1);
  });
});

describe("approval bindings and dependencies", () => {
  it("T9_stale_approval_unusable: a changed relied-on target invalidates the approval", async () => {
    const graph = await w.seedGraph(0);
    const proposalId = newId();
    const claim = w.claimEnvelope("another", w.agent);
    await w.ok(
      w.proposalEnvelope(proposalId, [{ envelope: claim.envelope }], {
        relied: [{ kind: "Claim", id: graph.claimId, revision: 1 }],
      }),
    );
    const digest = await w.digestOf(proposalId);
    const approval = w.approveEnvelope(
      proposalId,
      1,
      { patch_digest: digest, opIds: [claim.envelope.operation_id] },
      newId(),
      [{ kind: "Claim", id: graph.claimId, revision: 1 }],
    );
    await w.ok(approval.envelope);

    const next = newId();
    await w.ok(
      w.envelope(
        "ReviseClaim",
        { claim_id: graph.claimId, claim_revision_id: next, text: "moved on", scope: "all" },
        { targets: [mutating(graph.claimId, "Claim", 1), creating(next, "ClaimRevision")] },
      ),
    );
    const before = await w.graphRevisions();
    const attempt = await w.call(
      w.manualApplyEnvelope(
        proposalId,
        2,
        digest,
        [claim.envelope.operation_id],
        approval.approvalId,
      ),
    );
    expect(attempt).toMatchObject({ outcome: "CONFLICTED", reason_code: "APPROVAL_INVALID" });
    expect(await w.graphRevisions()).toBe(before);
  });

  it("T10_card_selection_missing_dependencies_cannot_apply", async () => {
    const boardId = newId();
    await w.ok(
      w.envelope(
        "CreateBoard",
        { board_id: boardId, title: "b" },
        { targets: [creating(boardId, "Board")] },
      ),
    );
    const proposalId = newId();
    const claim = w.claimEnvelope("card target", w.agent);
    const cardId = newId();
    const card = w.envelope(
      "CreateCard",
      {
        card_id: cardId,
        board_id: boardId,
        view_of: { kind: "Claim", id: claim.claimId, mode: "follow" },
        position: { x: 0, y: 0 },
        size: { width: 10, height: 10 },
      },
      { actor: w.agent, targets: [creating(cardId, "Card"), mutating(boardId, "Board", 1)] },
    );
    await w.ok(
      w.proposalEnvelope(proposalId, [
        { envelope: claim.envelope },
        { envelope: card, depends_on: [claim.envelope.operation_id] },
      ]),
    );
    const digest = await w.digestOf(proposalId);
    const onlyCard = w.approveEnvelope(proposalId, 1, {
      patch_digest: digest,
      opIds: [card.operation_id],
    });
    expect(await w.call(onlyCard.envelope)).toMatchObject({
      outcome: "REJECTED",
      reason_code: "REFERENCE_MISSING",
    });

    // INV-21: with the dependency selected, the card target is created in the same transaction.
    const both = w.approveEnvelope(proposalId, 1, {
      patch_digest: digest,
      opIds: [card.operation_id, claim.envelope.operation_id],
    });
    await w.ok(both.envelope);
    const applied = await w.ok(
      w.manualApplyEnvelope(
        proposalId,
        2,
        digest,
        [card.operation_id, claim.envelope.operation_id],
        both.approvalId,
      ),
    );
    expect(applied.proposal_state).toBe("APPLIED");
    expect((await w.head("Card", cardId)).content["view_of"]).toMatchObject({
      kind: "Claim",
      id: claim.claimId,
    });
  });

  it("INV21_card_target_must_be_applied: missing or proposal-only targets are rejected", async () => {
    const boardId = newId();
    await w.ok(
      w.envelope(
        "CreateBoard",
        { board_id: boardId, title: "b" },
        { targets: [creating(boardId, "Board")] },
      ),
    );
    const card = (target: Uuid, kind = "Claim") => {
      const cardId = newId();
      return w.envelope(
        "CreateCard",
        {
          card_id: cardId,
          board_id: boardId,
          view_of: { kind, id: target, mode: "follow" },
          position: { x: 0, y: 0 },
          size: { width: 10, height: 10 },
        },
        { targets: [creating(cardId, "Card"), mutating(boardId, "Board", 1)] },
      );
    };
    expect(await w.call(card(newId()))).toMatchObject({
      outcome: "REJECTED",
      reason_code: "TARGET_NOT_APPLIED",
    });
    const submitted = await w.submitClaimProposal();
    expect(await w.call(card(submitted.claim.claimId))).toMatchObject({
      outcome: "REJECTED",
      reason_code: "TARGET_NOT_APPLIED",
    });
    expect(await w.call(card(submitted.proposalId, "Proposal"))).toMatchObject({
      outcome: "REJECTED",
      reason_code: "PAYLOAD_INVALID",
    });
  });
});

describe("supersede (SUPERSEDED)", () => {
  it("T9b_superseded_approval_unusable: revising marks the old proposal in one transaction", async () => {
    const first = await approved("first");
    const secondId = newId();
    const secondClaim = w.claimEnvelope("second", w.agent);
    const submit = await w.ok(
      w.proposalEnvelope(secondId, [{ envelope: secondClaim.envelope }], {
        supersedes: { id: first.proposalId, revision: 2 },
      }),
    );
    expect(submit.results).toEqual(
      expect.arrayContaining([
        { kind: "Proposal", id: first.proposalId, revision: 3 },
        { kind: "Proposal", id: secondId, revision: 1 },
      ]),
    );
    expect((await w.head("Proposal", first.proposalId)).content["state"]).toBe("SUPERSEDED");
    expect((await w.head("Proposal", secondId)).content["supersedes_proposal_id"]).toBe(
      first.proposalId,
    );

    // The old proposal can no longer be approved or applied.
    const staleApply = w.manualApplyEnvelope(
      first.proposalId,
      3,
      first.digest,
      [first.opId],
      first.approvalId,
    );
    expect(await w.call(staleApply)).toMatchObject({
      outcome: "REJECTED",
      reason_code: "PROPOSAL_SUPERSEDED",
    });

    // The old approval cannot authorize the new proposal.
    const secondDigest = await w.digestOf(secondId);
    const secondApproval = w.approveEnvelope(secondId, 1, {
      patch_digest: secondDigest,
      opIds: [secondClaim.envelope.operation_id],
    });
    await w.ok(secondApproval.envelope);
    const reuse = w.manualApplyEnvelope(
      secondId,
      2,
      secondDigest,
      [secondClaim.envelope.operation_id],
      first.approvalId,
    );
    expect(await w.call(reuse)).toMatchObject({
      outcome: "CONFLICTED",
      reason_code: "APPROVAL_INVALID",
    });
    expect(await w.graphRevisions()).toBe(0);
  });

  it("an agent may supersede only its own proposals", async () => {
    const other = { kind: "agent" as const, id: newId(), job_id: newId() };
    await w.addMember(other);
    const theirs = await w.submitClaimProposal("theirs", { actor: other });
    const claim = w.claimEnvelope("mine", w.agent);
    const receipt = await w.call(
      w.proposalEnvelope(newId(), [{ envelope: claim.envelope }], {
        supersedes: { id: theirs.proposalId, revision: 1 },
      }),
    );
    expect(receipt).toMatchObject({ outcome: "REJECTED", reason_code: "AUTHORIZATION_DENIED" });
    expect((await w.head("Proposal", theirs.proposalId)).content["state"]).toBe("SUBMITTED");
  });
});

describe("AI-14 composite rollback", () => {
  it("AI14_composite_rollback: a failure after the first child leaves no trace and reserves no key", async () => {
    const proposalId = newId();
    const first = w.claimEnvelope("first", w.agent);
    const second = w.claimEnvelope("second", w.agent);
    await w.ok(
      w.proposalEnvelope(proposalId, [
        { envelope: first.envelope },
        { envelope: second.envelope, depends_on: [first.envelope.operation_id] },
      ]),
    );
    const digest = await w.digestOf(proposalId);
    const opIds = [first.envelope.operation_id, second.envelope.operation_id];
    const approval = w.approveEnvelope(proposalId, 1, { patch_digest: digest, opIds });
    await w.ok(approval.envelope);

    const snapshot = {
      commits: await w.commits(),
      outbox: await w.outbox(),
      revisions: await w.revisions(),
      operations: await operations(),
    };
    w.useHooks({
      afterChild: (index) => {
        if (index === 0) throw new Error("injected failure after first child");
      },
    });
    const apply = w.manualApplyEnvelope(proposalId, 2, digest, opIds, approval.approvalId);
    await expect(w.call(apply)).rejects.toThrow("injected failure");
    expect({
      commits: await w.commits(),
      outbox: await w.outbox(),
      revisions: await w.revisions(),
      operations: await operations(),
    }).toEqual(snapshot);
    expect((await w.head("Proposal", proposalId)).content["state"]).toBe("APPROVED");

    // The failed transaction reserved no idempotency key: the same request now succeeds.
    w.useHooks({});
    const retry = await w.ok(apply);
    expect(retry.proposal_state).toBe("APPLIED");
    expect(await w.commits()).toBe(snapshot.commits + 1);
  });
});
