import { newId, type Receipt, type Uuid } from "@cboard/contracts";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { World, creating, mutating } from "./harness.js";

let a: World;
let b: World;
beforeAll(async () => {
  a = await World.create();
  b = await World.create();
});
afterAll(async () => {
  await a.close();
  await b.close();
});

/** Receipt with the per-request operation ID and the probed ID masked, for comparison. */
function shape(receipt: Receipt, probed: Uuid): unknown {
  return JSON.parse(JSON.stringify({ ...receipt, operation_id: null }).replaceAll(probed, "<id>"));
}

describe("Q7 workspace-scoped keys", () => {
  it("ISO_foreign_workspace_id_reuse: reusing another workspace's IDs reveals nothing", async () => {
    const theirs = b.claimEnvelope("workspace B claim");
    await b.ok(theirs.envelope);

    // Same claim, claim-revision and operation IDs in workspace A: an independent object.
    const reused = a.envelope(
      "CreateClaim",
      {
        claim_id: theirs.claimId,
        claim_revision_id: theirs.revisionId,
        text: "workspace A claim",
        scope: "all",
      },
      {
        targets: [creating(theirs.claimId, "Claim"), creating(theirs.revisionId, "ClaimRevision")],
      },
    );
    const mine = await a.ok({ ...reused, operation_id: theirs.envelope.operation_id });
    expect(mine.results).toEqual([
      { kind: "ClaimRevision", id: theirs.revisionId, revision: 1 },
      { kind: "Claim", id: theirs.claimId, revision: 1 },
    ]);
    expect((await a.revision("ClaimRevision", theirs.revisionId, 1))["text"]).toBe(
      "workspace A claim",
    );
    expect((await b.revision("ClaimRevision", theirs.revisionId, 1))["text"]).toBe(
      "workspace B claim",
    );

    // A card in A viewing a claim that exists only in B answers exactly like a random ID.
    const hidden = b.claimEnvelope("only in B");
    await b.ok(hidden.envelope);
    const boardId = newId();
    await a.ok(
      a.envelope(
        "CreateBoard",
        { board_id: boardId, title: "probe" },
        { targets: [creating(boardId, "Board")] },
      ),
    );
    const probe = async (target: Uuid) => {
      const cardId = newId();
      return a.call(
        a.envelope(
          "CreateCard",
          {
            card_id: cardId,
            board_id: boardId,
            view_of: { kind: "Claim", id: target, mode: "follow" },
            position: { x: 0, y: 0 },
            size: { width: 10, height: 10 },
          },
          { targets: [creating(cardId, "Card"), mutating(boardId, "Board", 1)] },
        ),
      );
    };
    const random = newId();
    const existing = await probe(hidden.claimId);
    expect(existing).toMatchObject({ outcome: "REJECTED", reason_code: "TARGET_NOT_APPLIED" });
    expect(shape(existing, hidden.claimId)).toEqual(shape(await probe(random), random));
  });

  it("FK_cross_kind_references_enforced: a reference into another workspace is refused", async () => {
    const { snapshotId } = await b.addSource("only in workspace B");
    const client = await a.owner.connect();
    try {
      await client.query("BEGIN");
      await client.query("SET CONSTRAINTS ALL IMMEDIATE");
      await expect(
        client.query(
          `INSERT INTO excerpts (workspace_id, id, snapshot_id, exact_quote, anchor_state,
                                 created_by, created_operation_id)
           VALUES ($1, $2, $3, 'only', 'unresolved', '{}', $4)`,
          [a.workspace, newId(), snapshotId, newId()],
        ),
      ).rejects.toMatchObject({ code: "23503" });
    } finally {
      await client.query("ROLLBACK");
      client.release();
    }
  });
});
