import { CedarAuthorizationEvaluator } from "@cboard/authorization";
import { newId, type HumanSession } from "@cboard/contracts";
import { OperationService } from "@cboard/operation-service";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { World, creating } from "./harness.js";

let w: World;
let service: OperationService;
beforeAll(async () => {
  w = await World.create();
  service = new OperationService({ db: w.db, evaluator: new CedarAuthorizationEvaluator() });
});
afterAll(async () => {
  await w.close();
});

const sessionOf = (id = w.human.id): HumanSession => ({
  kind: "human_session",
  principal_id: id,
  session_id: "s1",
});

function board(options: Parameters<World["envelope"]>[2] = {}) {
  const boardId = newId();
  return w.envelope(
    "CreateBoard",
    { board_id: boardId, title: "b" },
    { targets: [creating(boardId, "Board")], ...options },
  );
}

describe("submitAsHuman", () => {
  it("AUTH_actor_binding", async () => {
    const key = `k-${newId()}`;
    const good = board({ key });
    const cases = [
      { ...good, actor: { ...good.actor, id: newId() } },
      { ...good, on_behalf_of: newId() },
      { ...good, actor: w.agent },
      { ...good, actor: { ...good.actor, job_id: newId() } },
    ];
    for (const bad of cases) {
      expect(await service.submitAsHuman(bad, sessionOf())).toMatchObject({
        outcome: "REJECTED",
        reason_code: "UNAUTHENTICATED",
      });
    }
    expect(
      await w.count(`SELECT count(*) AS n FROM operations WHERE idempotency_key = $1`, [key]),
    ).toBe(0);
    expect(await service.submitAsHuman(good, sessionOf())).toMatchObject({ outcome: "ACCEPTED" });
  });

  it("matching session yields the same receipt as submit", async () => {
    const envelope = board();
    const first = await service.submitAsHuman(envelope, sessionOf());
    expect(first.outcome).toBe("ACCEPTED");
    expect(await service.submit(envelope)).toEqual(first);
  });

  it("non-member human session keeps existing behavior", async () => {
    const outsider = { kind: "human" as const, id: newId(), job_id: null };
    const envelope = { ...board({ actor: outsider }), on_behalf_of: outsider.id };
    expect(await service.submitAsHuman(envelope, sessionOf(outsider.id))).toMatchObject({
      outcome: "REJECTED",
      reason_code: "UNAUTHENTICATED",
    });
  });

  it("AGENT_path_unchanged", async () => {
    const { proposalId } = await w.submitClaimProposal();
    expect((await w.head("Proposal", proposalId)).revision).toBe(1);
    expect(await service.submit(board())).toMatchObject({ outcome: "ACCEPTED" });
  });
});
