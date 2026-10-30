import { newId, type RecordKind, type Uuid } from "@cboard/contracts";
import { Tx } from "@cboard/postgres";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { World, chunkDigest, creating, mutating } from "./harness.js";

let w: World;
let boardId: Uuid;
beforeAll(async () => {
  w = await World.create();
  boardId = await w.seedBoard();
});
afterAll(async () => {
  await w.close();
});

/**
 * Commits `competitor` from another connection on the `nth` in-transaction read of
 * (kind, id): after checkTargets, before the operation's own read (READ COMMITTED window).
 */
async function racing<T>(
  kind: RecordKind,
  id: Uuid,
  nth: number,
  competitor: () => Promise<unknown>,
  body: () => Promise<T>,
): Promise<T> {
  // eslint-disable-next-line @typescript-eslint/unbound-method -- re-invoked with explicit this below
  const original = Tx.prototype.current;
  let reads = 0;
  let raced = false;
  Tx.prototype.current = async function (this: Tx, ws, k, i) {
    if (!raced && k === kind && i === id && ++reads === nth) {
      raced = true;
      await competitor();
    }
    return original.call(this, ws, k, i);
  };
  try {
    const result = await body();
    expect(raced).toBe(true);
    return result;
  } finally {
    Tx.prototype.current = original;
  }
}

const move = (cardId: Uuid, x: number, expected: number) =>
  w.envelope(
    "MoveCard",
    { card_id: cardId, destination_frame_id: null, position: { x, y: 0 } },
    { targets: [mutating(cardId, "Card", expected)] },
  );

function points(startT: number) {
  return [0, 1, 2].map((i) => ({ x: i, y: i, t: startT + i, pressure: 0.5 }));
}

const append = (strokeId: Uuid, index: number, startT: number) =>
  w.envelope(
    "AppendStrokeChunk",
    {
      stroke_id: strokeId,
      board_id: boardId,
      pointer_type: "pen",
      coordinate_space: "board",
      chunk: { id: newId(), index, points: points(startT), digest: chunkDigest(points(startT)) },
    },
    {
      targets: [
        index === 0 ? creating(strokeId, "Stroke") : mutating(strokeId, "Stroke", index),
        mutating(boardId, "Board", 1),
      ],
    },
  );

describe("COL-02 expected revision is enforced after checkTargets (READ COMMITTED)", () => {
  it("COL02_MoveCard_intervening_write_conflicted: competitor survives, nothing partial", async () => {
    const cardId = await w.seedCard(boardId);
    const [commits, outbox, cards] = [
      await w.commits(),
      await w.outbox(),
      await w.revisions("Card"),
    ];
    const receipt = await racing(
      "Card",
      cardId,
      2,
      () => w.ok(move(cardId, 99, 1)),
      () => w.call(move(cardId, 5, 1)),
    );
    expect(receipt).toMatchObject({
      outcome: "CONFLICTED",
      reason_code: "STALE_PRECONDITION",
      current_revisions: [{ kind: "Card", id: cardId, revision: 2 }],
    });
    const head = await w.head("Card", cardId);
    expect(head.revision).toBe(2);
    expect(head.content["position"]).toEqual({ x: 99, y: 0 });
    // Only the competitor's commit, outbox event and revision exist.
    expect(await w.commits()).toBe(commits + 1);
    expect(await w.outbox()).toBe(outbox + 1);
    expect(await w.revisions("Card")).toBe(cards + 1);
  });

  it("COL02_AppendStrokeChunk_intervening_append_conflicted_not_rejected", async () => {
    const strokeId = newId();
    await w.ok(append(strokeId, 0, 0));
    const [commits, outbox, strokes] = [
      await w.commits(),
      await w.outbox(),
      await w.revisions("Stroke"),
    ];
    // Both clients expect revision 1 and send chunk index 1; the competitor lands first.
    const receipt = await racing(
      "Stroke",
      strokeId,
      2,
      () => w.ok(append(strokeId, 1, 100)),
      () => w.call(append(strokeId, 1, 200)),
    );
    expect(receipt).toMatchObject({
      outcome: "CONFLICTED",
      reason_code: "STALE_PRECONDITION",
      current_revisions: [{ kind: "Stroke", id: strokeId, revision: 2 }],
    });
    const head = await w.head("Stroke", strokeId);
    expect(head.revision).toBe(2);
    expect(head.content["chunk_refs"]).toHaveLength(2);
    expect(await w.commits()).toBe(commits + 1);
    expect(await w.outbox()).toBe(outbox + 1);
    expect(await w.revisions("Stroke")).toBe(strokes + 1);
  });

  it("COL02_sequential_appends_unaffected: a non-racing append advances normally", async () => {
    const strokeId = newId();
    await w.ok(append(strokeId, 0, 0));
    await w.ok(append(strokeId, 1, 100));
    expect((await w.head("Stroke", strokeId)).revision).toBe(2);
  });
});
