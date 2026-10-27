import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { World, mutating } from "./harness.js";

let w: World;
beforeEach(async () => {
  w = await World.create();
});
afterEach(async () => {
  await w.close();
});

describe("MoveCard board ownership (WB)", () => {
  it("WB_move_card_into_other_board_frame_rejected_card_unchanged", async () => {
    const boardA = await w.seedBoard();
    const boardB = await w.seedBoard();
    const cardId = await w.seedCard(boardA);
    const foreign = await w.seedFrame(boardB);
    const before = await w.head("Card", cardId);
    const receipt = await w.call(
      w.envelope(
        "MoveCard",
        { card_id: cardId, destination_frame_id: foreign, position: { x: 5, y: 5 } },
        {
          targets: [mutating(cardId, "Card", before.revision), mutating(foreign, "Frame", 1)],
        },
      ),
    );
    expect(receipt).toMatchObject({ outcome: "REJECTED", reason_code: "STRUCTURAL_VIOLATION" });
    expect(await w.head("Card", cardId)).toEqual(before);
  });

  it("WB_move_card_same_board_frame_succeeds", async () => {
    const board = await w.seedBoard();
    const cardId = await w.seedCard(board);
    const frame = await w.seedFrame(board);
    await w.ok(
      w.envelope(
        "MoveCard",
        { card_id: cardId, destination_frame_id: frame, position: { x: 5, y: 5 } },
        { targets: [mutating(cardId, "Card", 1), mutating(frame, "Frame", 1)] },
      ),
    );
    const moved = await w.head("Card", cardId);
    expect(moved.revision).toBe(2);
    expect(moved.content["frame_id"]).toBe(frame);
  });
});
