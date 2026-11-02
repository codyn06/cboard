import { newId, type Uuid } from "@cboard/contracts";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { World, chunkDigest, creating, mutating, type Actor } from "./harness.js";

let w: World;
let boardId: Uuid;
beforeAll(async () => {
  w = await World.create();
  boardId = await w.seedBoard();
});
afterAll(async () => {
  await w.close();
});

function pts(count: number, startT = 0) {
  return Array.from({ length: count }, (_, i) => ({
    x: i * 1.5,
    y: i,
    t: startT + i * 8,
    pressure: i % 2 === 0 ? 0.4 : 0.6,
  }));
}

/** Appends `n` open chunks and returns their digests; the stroke ends at revision n. */
async function openStroke(n: number, actor: Actor = w.human) {
  const strokeId = newId();
  const digests: string[] = [];
  for (let i = 0; i < n; i++) {
    const points = pts(4, i * 100);
    digests.push(chunkDigest(points));
    await w.ok(
      w.envelope(
        "AppendStrokeChunk",
        {
          stroke_id: strokeId,
          board_id: boardId,
          pointer_type: "pen",
          coordinate_space: "board",
          chunk: { id: newId(), index: i, points, digest: chunkDigest(points) },
        },
        {
          actor,
          targets: [
            i === 0 ? creating(strokeId, "Stroke") : mutating(strokeId, "Stroke", i),
            mutating(boardId, "Board", 1),
          ],
        },
      ),
    );
  }
  return { strokeId, digests };
}

function seal(
  strokeId: Uuid,
  revision: number,
  overrides: Record<string, unknown> = {},
  options: { actor?: Actor; key?: string } = {},
) {
  return w.envelope(
    "SealStroke",
    {
      stroke_id: strokeId,
      board_id: boardId,
      end_state: "interrupted",
      expected_chunk_count: 2,
      last_chunk_digest: "",
      ...overrides,
    },
    {
      ...options,
      targets: [mutating(strokeId, "Stroke", revision), mutating(boardId, "Board", 1)],
    },
  );
}

const chunkRows = async (strokeId: Uuid) =>
  (
    await w.owner.query<{ idx: number; id: string; points: string; digest: string }>(
      `SELECT idx, id, points::text AS points, digest FROM stroke_chunks WHERE stroke_id = $1 ORDER BY idx`,
      [strokeId],
    )
  ).rows;

describe("SealStroke", () => {
  it("T1_crash_after_points_before_seal", async () => {
    const { strokeId, digests } = await openStroke(2);
    const before = await chunkRows(strokeId);
    const receipt = await w.ok(seal(strokeId, 2, { last_chunk_digest: digests[1] }));
    expect(receipt.effect).toBe("presentation");
    const head = await w.head("Stroke", strokeId);
    expect(head.revision).toBe(3);
    expect(head.content["end_state"]).toBe("interrupted");
    expect(head.content["pressure_reported"]).toBe(true);
    expect(await chunkRows(strokeId)).toEqual(before);
  });

  it("SEAL_idempotent_retry_same_envelope", async () => {
    const { strokeId, digests } = await openStroke(2);
    const envelope = seal(strokeId, 2, { last_chunk_digest: digests[1] });
    const first = await w.ok(envelope);
    const second = await w.call(envelope);
    expect(second).toEqual(first);
    expect((await w.head("Stroke", strokeId)).revision).toBe(3);
  });

  it("SEAL_stale_count_conflicts", async () => {
    const { strokeId, digests } = await openStroke(2);
    const receipt = await w.call(
      seal(strokeId, 2, { expected_chunk_count: 1, last_chunk_digest: digests[0] }),
    );
    expect(receipt).toMatchObject({
      outcome: "CONFLICTED",
      reason_code: "STALE_PRECONDITION",
      current_revisions: [{ kind: "Stroke", id: strokeId, revision: 2 }],
    });
  });

  it("SEAL_stale_revision_conflicts", async () => {
    const { strokeId, digests } = await openStroke(2);
    const receipt = await w.call(seal(strokeId, 1, { last_chunk_digest: digests[1] }));
    expect(receipt).toMatchObject({ outcome: "CONFLICTED", reason_code: "STALE_PRECONDITION" });
  });

  it("SEAL_stale_expected_revision_with_matching_chunks_changes_nothing", async () => {
    const { strokeId, digests } = await openStroke(2);
    // Client read revision 1; the head is now revision 2, but count and digest still match.
    const receipt = await w.call(seal(strokeId, 1, { last_chunk_digest: digests[1] }));
    expect(receipt).toMatchObject({
      outcome: "CONFLICTED",
      reason_code: "STALE_PRECONDITION",
      current_revisions: expect.arrayContaining([
        { kind: "Stroke", id: strokeId, revision: 2 },
      ]) as unknown,
    });
    const head = await w.head("Stroke", strokeId);
    expect(head.revision).toBe(2);
    expect(head.content["end_state"]).toBe("open");
  });

  it("SEAL_digest_mismatch_rejected", async () => {
    const { strokeId, digests } = await openStroke(2);
    const receipt = await w.call(seal(strokeId, 2, { last_chunk_digest: digests[0] }));
    expect(receipt).toMatchObject({ outcome: "REJECTED", reason_code: "STROKE_DIGEST_MISMATCH" });
  });

  it("SEAL_already_sealed", async () => {
    const { strokeId, digests } = await openStroke(2);
    await w.ok(seal(strokeId, 2, { last_chunk_digest: digests[1] }));
    expect(await w.call(seal(strokeId, 3, { last_chunk_digest: digests[1] }))).toMatchObject({
      outcome: "REJECTED",
      reason_code: "STROKE_SEALED",
    });

    const terminal = newId();
    const points = pts(3);
    await w.ok(
      w.envelope(
        "AppendStrokeChunk",
        {
          stroke_id: terminal,
          board_id: boardId,
          pointer_type: "pen",
          coordinate_space: "board",
          chunk: { id: newId(), index: 0, points, digest: chunkDigest(points) },
          end_state: "completed",
        },
        { targets: [creating(terminal, "Stroke"), mutating(boardId, "Board", 1)] },
      ),
    );
    expect(
      await w.call(
        seal(terminal, 1, { expected_chunk_count: 1, last_chunk_digest: chunkDigest(points) }),
      ),
    ).toMatchObject({ outcome: "REJECTED", reason_code: "STROKE_SEALED" });
  });

  it("SEAL_non_creator_denied", async () => {
    const { strokeId, digests } = await openStroke(2);
    const other = await w.newHuman();
    const receipt = await w.call(
      seal(strokeId, 2, { last_chunk_digest: digests[1] }, { actor: other }),
    );
    expect(receipt).toMatchObject({ outcome: "REJECTED", reason_code: "AUTHORIZATION_DENIED" });
  });

  it("SEAL_wrong_board", async () => {
    const { strokeId, digests } = await openStroke(2);
    const otherBoard = await w.seedBoard();
    const envelope = w.envelope(
      "SealStroke",
      {
        stroke_id: strokeId,
        board_id: otherBoard,
        end_state: "interrupted",
        expected_chunk_count: 2,
        last_chunk_digest: digests[1],
      },
      { targets: [mutating(strokeId, "Stroke", 2), mutating(otherBoard, "Board", 1)] },
    );
    expect(await w.call(envelope)).toMatchObject({
      outcome: "REJECTED",
      reason_code: "STRUCTURAL_VIOLATION",
    });
  });

  it("SEAL_no_points_written", async () => {
    const { strokeId, digests } = await openStroke(3);
    const count = () =>
      w.count(`SELECT count(*) AS n FROM stroke_chunks WHERE stroke_id = $1`, [strokeId]);
    expect(await count()).toBe(3);
    await w.ok(seal(strokeId, 3, { expected_chunk_count: 3, last_chunk_digest: digests[2] }));
    expect(await count()).toBe(3);
  });

  it("append after SealStroke is rejected STROKE_SEALED", async () => {
    const { strokeId, digests } = await openStroke(2);
    await w.ok(seal(strokeId, 2, { last_chunk_digest: digests[1] }));
    const points = pts(2);
    const late = w.envelope(
      "AppendStrokeChunk",
      {
        stroke_id: strokeId,
        board_id: boardId,
        pointer_type: "pen",
        coordinate_space: "board",
        chunk: { id: newId(), index: 2, points, digest: chunkDigest(points) },
      },
      { targets: [mutating(strokeId, "Stroke", 3), mutating(boardId, "Board", 1)] },
    );
    expect(await w.call(late)).toMatchObject({ outcome: "REJECTED", reason_code: "STROKE_SEALED" });
  });

  it("SEAL_key_reused_with_different_payload", async () => {
    const { strokeId, digests } = await openStroke(2);
    const key = `seal-${newId()}`;
    await w.ok(seal(strokeId, 2, { last_chunk_digest: digests[1] }, { key }));
    const other = seal(
      strokeId,
      2,
      { last_chunk_digest: digests[1], end_state: "abandoned" },
      { key },
    );
    expect(await w.call(other)).toMatchObject({
      outcome: "REJECTED",
      reason_code: "IDEMPOTENCY_KEY_REUSED",
    });
  });
});
