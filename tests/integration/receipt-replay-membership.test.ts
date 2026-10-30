import { newId } from "@cboard/contracts";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { World, creating } from "./harness.js";

let w: World;
beforeEach(async () => {
  w = await World.create();
});
afterEach(async () => {
  await w.close();
});

function boardFor(actorHuman: Awaited<ReturnType<World["newHuman"]>>) {
  const boardId = newId();
  const envelope = {
    ...w.envelope(
      "CreateBoard",
      { board_id: boardId, title: "secret title" },
      { actor: actorHuman, targets: [creating(boardId, "Board")] },
    ),
    on_behalf_of: actorHuman.id,
  };
  return { boardId, envelope };
}

const storedReceipt = async (key: string) =>
  (
    await w.owner.query<{ receipt: unknown }>(
      `SELECT receipt FROM operations WHERE workspace_id = $1 AND idempotency_key = $2`,
      [w.workspace, key],
    )
  ).rows.map((r) => JSON.stringify(r.receipt));

const canonicalRows = async () => ({
  commits: await w.commits(),
  outbox: await w.outbox(),
  revisions: await w.revisions(),
  operations: await w.count(`SELECT count(*) AS n FROM operations WHERE workspace_id = $1`, [
    w.workspace,
  ]),
});

describe("AI-17 cached receipts require current membership", () => {
  it("AUTH_replay_after_revocation_discloses_nothing: exact retry, no writes, original intact", async () => {
    const member = await w.newHuman();
    const { envelope } = boardFor(member);
    const first = await w.ok(envelope);
    const [original] = await storedReceipt(envelope.idempotency_key);
    const before = await canonicalRows();

    await w.removeMember(member);
    const retry = await w.call(envelope);
    expect(retry).toMatchObject({ outcome: "REJECTED", reason_code: "UNAUTHENTICATED" });
    const text = JSON.stringify(retry);
    expect(text).not.toContain(first.commit_id);
    expect(retry).not.toHaveProperty("commit_sequence");
    expect(text).not.toContain("results");

    expect(await canonicalRows()).toEqual(before);
    expect(await storedReceipt(envelope.idempotency_key)).toEqual([original]);

    // Re-added member (new membership row semantics): the original receipt is unchanged.
    await w.owner.query(
      `UPDATE workspace_members SET removed_at = NULL WHERE workspace_id = $1 AND principal_id = $2`,
      [w.workspace, member.id],
    );
    expect(await w.call(envelope)).toEqual(first);
  });

  it("AUTH_replay_authorized_retry: still replays the cached receipt with no new writes", async () => {
    const { envelope } = boardFor(w.human);
    const first = await w.ok(envelope);
    const before = await canonicalRows();
    expect(await w.call(envelope)).toEqual(first);
    expect(await canonicalRows()).toEqual(before);
  });

  it("AUTH_replay_key_reuse: different digest conflicts for members, discloses nothing after revocation", async () => {
    const member = await w.newHuman();
    const { envelope } = boardFor(member);
    await w.ok(envelope);
    const changed = {
      ...envelope,
      operation_id: newId(),
      payload: { ...(envelope.payload as object), title: "other" },
    };
    expect(await w.call(changed)).toMatchObject({
      outcome: "REJECTED",
      reason_code: "IDEMPOTENCY_KEY_REUSED",
    });

    await w.removeMember(member);
    const before = await canonicalRows();
    const denied = await w.call({ ...changed, operation_id: newId() });
    expect(denied).toMatchObject({ outcome: "REJECTED", reason_code: "UNAUTHENTICATED" });
    expect(JSON.stringify(denied)).not.toContain("IDEMPOTENCY_KEY_REUSED");
    expect(await canonicalRows()).toEqual(before);
  });

  it("AUTH_replay_agent_valid_retry: agent proposal and Auto apply retries replay normally", async () => {
    const job = await w.seedJob();
    const policy = await w.seedAutoPolicy();
    const proposal = await w.submitClaimProposal("Auto replay claim");
    const proposalEnv = w.proposalEnvelope(newId(), [
      { envelope: w.claimEnvelope("second", w.agent).envelope },
    ]);
    const submitted = await w.ok(proposalEnv);
    expect(await w.call(proposalEnv)).toEqual(submitted);

    const apply = w.autoApplyEnvelope(
      proposal.proposalId,
      1,
      await w.digestOf(proposal.proposalId),
      [proposal.opId],
      { id: policy.id, revision: 1 },
      job,
    );
    const applied = await w.ok(apply);
    const before = await canonicalRows();
    expect(await w.call(apply)).toEqual(applied);
    expect(await canonicalRows()).toEqual(before);

    await w.removeMember(w.agent);
    expect(await w.call(apply)).toMatchObject({
      outcome: "REJECTED",
      reason_code: "UNAUTHENTICATED",
    });
    expect(await canonicalRows()).toEqual(before);
  });
});
