import { newId, type Uuid } from "@cboard/contracts";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { World } from "./harness.js";

let w: World;
beforeEach(async () => {
  w = await World.create();
});
afterEach(async () => {
  await w.close();
});

type Placement = "omit" | "null" | "other" | "designated";

/** Auto-applies a [claim, card] proposal under a policy whose frame_ids come from `frameIds`. */
async function autoCard(
  frameIds: (designated: Uuid) => Uuid[],
  placement: Placement,
  policyBoard?: Uuid,
) {
  const board = await w.seedBoard();
  const designated = await w.seedFrame(board);
  const other = await w.seedFrame(board);
  const job = await w.seedJob();
  const policy = await w.seedAutoPolicy({
    scope: { board_id: policyBoard ?? board, frame_ids: frameIds(designated) },
  });
  const claim = w.claimEnvelope("placed claim", w.agent);
  const frame = { omit: undefined, null: null, other, designated }[placement];
  const card = w.cardEnvelope(board, claim.claimId, frame, w.agent);
  const proposalId = newId();
  await w.ok(
    w.proposalEnvelope(
      proposalId,
      [
        { envelope: claim.envelope },
        { envelope: card.envelope, depends_on: [claim.envelope.operation_id] },
      ],
      { relied: frame ? [{ kind: "Frame", id: frame, revision: 1 }] : [] },
    ),
  );
  const digest = await w.digestOf(proposalId);
  const before = { graph: await w.graphRevisions(), cards: await w.revisions("Card") };
  const receipt = await w.ok(
    w.autoApplyEnvelope(
      proposalId,
      1,
      digest,
      [claim.envelope.operation_id, card.envelope.operation_id],
      { id: policy.id, revision: 1 },
      job,
    ),
  );
  return { receipt, before, cardId: card.cardId };
}

async function expectHeld(r: Awaited<ReturnType<typeof autoCard>>) {
  expect(r.receipt).toMatchObject({ effect: "governance", proposal_state: "NEEDS_REVIEW" });
  expect(r.receipt.reason_codes).toContain("POLICY_DENIED");
  expect(await w.graphRevisions()).toBe(r.before.graph);
  expect(await w.revisions("Card")).toBe(r.before.cards);
}

describe("Auto CreateCard placement scope (INV-16, AI-17)", () => {
  it("AI17_auto_card_omitted_frame_needs_review: held composite leaves no partial writes", async () => {
    await expectHeld(await autoCard((f) => [f], "omit"));
  });

  it("AI17_auto_card_null_frame_needs_review", async () => {
    await expectHeld(await autoCard((f) => [f], "null"));
  });

  it("AI17_auto_card_unauthorized_frame_needs_review", async () => {
    await expectHeld(await autoCard((f) => [f], "other"));
  });

  it("AI17_auto_card_empty_frame_ids_authorizes_no_placement", async () => {
    await expectHeld(await autoCard(() => [], "designated"));
  });

  it("AI17_auto_card_other_board_needs_review", async () => {
    await expectHeld(await autoCard((f) => [f], "designated", newId()));
  });

  it("AI17_auto_card_designated_frame_incorporates", async () => {
    const r = await autoCard((f) => [f], "designated");
    expect(r.receipt).toMatchObject({ effect: "active_graph", proposal_state: "APPLIED" });
    expect((await w.head("Card", r.cardId)).revision).toBe(1);
  });

  it("WB_human_unframed_create_card_succeeds", async () => {
    const board = await w.seedBoard();
    const claim = w.claimEnvelope("human claim");
    await w.ok(claim.envelope);
    const card = w.cardEnvelope(board, claim.claimId);
    await w.ok(card.envelope);
    expect((await w.head("Card", card.cardId)).content["frame_id"]).toBeNull();
  });
});
