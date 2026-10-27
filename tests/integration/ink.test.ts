import { newId, type Uuid } from "@cboard/contracts";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { World, chunkDigest, creating, mutating } from "./harness.js";

let w: World;
let boardId: Uuid;
beforeAll(async () => {
  w = await World.create();
  boardId = newId();
  await w.ok(
    w.envelope(
      "CreateBoard",
      { board_id: boardId, title: "ink" },
      { targets: [creating(boardId, "Board")] },
    ),
  );
});
afterAll(async () => {
  await w.close();
});

function points(count: number, startT = 0) {
  return Array.from({ length: count }, (_, i) => ({
    x: i * 1.5,
    y: Math.sin(i) * 10,
    t: startT + i * 8,
    pressure: i % 2 === 0 ? 0.4 : 0.6,
  }));
}

function chunk(
  strokeId: Uuid,
  index: number,
  pts = points(5),
  extra: Record<string, unknown> = {},
  actor = w.human,
) {
  const chunkId = newId();
  return {
    chunkId,
    envelope: w.envelope(
      "AppendStrokeChunk",
      {
        stroke_id: strokeId,
        board_id: boardId,
        pointer_type: "pen",
        coordinate_space: "board",
        chunk: { id: chunkId, index, points: pts, digest: chunkDigest(pts) },
        ...extra,
      },
      {
        actor,
        targets: [
          index === 0 ? creating(strokeId, "Stroke") : mutating(strokeId, "Stroke", index),
          mutating(boardId, "Board", 1),
        ],
      },
    ),
  };
}

describe("AppendStrokeChunk (presentation effect, INV-2)", () => {
  it("appends chunks as presentation commits and seals the stroke", async () => {
    const strokeId = newId();
    const first = chunk(strokeId, 0);
    const receipt = await w.ok(first.envelope);
    expect(receipt.effect).toBe("presentation");
    await w.ok(chunk(strokeId, 1).envelope);
    await w.ok(chunk(strokeId, 2, points(3), { end_state: "completed" }).envelope);

    const head = await w.head("Stroke", strokeId);
    expect(head.content["end_state"]).toBe("completed");
    expect((head.content["chunk_refs"] as string[]).length).toBe(3);

    const late = chunk(strokeId, 3);
    expect(
      await w.call({
        ...late.envelope,
        targets: [mutating(strokeId, "Stroke", 3), mutating(boardId, "Board", 1)],
      }),
    ).toMatchObject({ outcome: "REJECTED", reason_code: "STROKE_SEALED" });
  });

  it("INV2_raw_pressure_preserved: constant 0.5 is stored raw and flagged unreported at seal", async () => {
    const flat = (n: number, startT: number) =>
      Array.from({ length: n }, (_, i) => ({ x: i, y: i, t: startT + i, pressure: 0.5 }));
    const strokeId = newId();
    const first = flat(4, 0);
    await w.ok(chunk(strokeId, 0, first).envelope);
    expect((await w.head("Stroke", strokeId)).content["pressure_reported"]).toBeNull();
    await w.ok(chunk(strokeId, 1, flat(3, 10), { end_state: "completed" }).envelope);
    expect((await w.head("Stroke", strokeId)).content["pressure_reported"]).toBe(false);
    const stored = await w.owner.query<{ points: unknown; digest: string }>(
      `SELECT points, digest FROM stroke_chunks WHERE workspace_id = $1 AND stroke_id = $2 AND idx = 0`,
      [w.workspace, strokeId],
    );
    expect(stored.rows[0]?.points).toEqual(first);
    expect(stored.rows[0]?.digest).toBe(chunkDigest(first));

    const varying = newId();
    await w.ok(chunk(varying, 0, points(5), { end_state: "completed" }).envelope);
    expect((await w.head("Stroke", varying)).content["pressure_reported"]).toBe(true);

    const missing = chunk(newId(), 0, [{ x: 0, y: 0, t: 0 }] as unknown as ReturnType<
      typeof points
    >);
    expect(await w.call(missing.envelope)).toMatchObject({
      outcome: "REJECTED",
      reason_code: "PAYLOAD_INVALID",
    });
  });

  it("INV2_later_chunk_cannot_restate_pointer_type", async () => {
    const strokeId = newId();
    const flat = [{ x: 0, y: 0, t: 0, pressure: 0.5 }];
    await w.ok(chunk(strokeId, 0, flat).envelope);
    const relabel = chunk(strokeId, 1, [{ x: 1, y: 1, t: 1, pressure: 0.5 }], {
      end_state: "completed",
    });
    (relabel.envelope.payload as { pointer_type: string }).pointer_type = "mouse";
    expect(await w.call(relabel.envelope)).toMatchObject({
      outcome: "REJECTED",
      reason_code: "PAYLOAD_INVALID",
    });
    expect((await w.head("Stroke", strokeId)).content["end_state"]).toBe("open");
  });

  it("T1_T2_INV2: original points are immutable and unchanged by later chunks", async () => {
    const strokeId = newId();
    const original = points(6);
    await w.ok(chunk(strokeId, 0, original).envelope);
    await w.ok(chunk(strokeId, 1, points(4, 100)).envelope);
    const stored = await w.owner.query<{ points: unknown }>(
      `SELECT points FROM stroke_chunks WHERE stroke_id = $1 AND idx = 0`,
      [strokeId],
    );
    expect(stored.rows[0]?.points).toEqual(original);
    await expect(
      w.runtimePool.query(`UPDATE stroke_chunks SET points = '[]' WHERE stroke_id = $1`, [
        strokeId,
      ]),
    ).rejects.toMatchObject({ code: "42501" });
    await expect(
      w.owner.query(`DELETE FROM stroke_chunks WHERE stroke_id = $1`, [strokeId]),
    ).rejects.toMatchObject({ code: "23000" });
  });

  it("rejects a bad digest, non-monotone time, a skipped index and agent writers", async () => {
    const strokeId = newId();
    const bad = chunk(strokeId, 0);
    const tampered = {
      ...bad.envelope,
      payload: { ...(bad.envelope.payload as Record<string, unknown>) },
    };
    (tampered.payload as { chunk: { digest: string } }).chunk = {
      ...(bad.envelope.payload as { chunk: { digest: string } }).chunk,
      digest: "0".repeat(64),
    };
    expect(await w.call(tampered)).toMatchObject({
      outcome: "REJECTED",
      reason_code: "PAYLOAD_INVALID",
    });

    const backwards = chunk(strokeId, 0, [
      { x: 0, y: 0, t: 10, pressure: 0.5 },
      { x: 1, y: 1, t: 5, pressure: 0.5 },
    ]);
    expect(await w.call(backwards.envelope)).toMatchObject({
      outcome: "REJECTED",
      reason_code: "PAYLOAD_INVALID",
    });

    await w.ok(chunk(strokeId, 0).envelope);
    const skipped = chunk(strokeId, 2);
    expect(
      await w.call({
        ...skipped.envelope,
        targets: [mutating(strokeId, "Stroke", 1), mutating(boardId, "Board", 1)],
      }),
    ).toMatchObject({ outcome: "REJECTED", reason_code: "PAYLOAD_INVALID" });

    const agentStroke = chunk(newId(), 0, points(2), {}, w.agent);
    expect(await w.call(agentStroke.envelope)).toMatchObject({
      outcome: "REJECTED",
      reason_code: "AUTHORIZATION_DENIED",
    });
  });

  it("chunk_commit_timing: informal per-chunk commit latency (not a performance gate)", async () => {
    const strokeId = newId();
    const samples: number[] = [];
    const count = 200;
    for (let i = 0; i < count; i++) {
      const next = chunk(strokeId, i, points(20, i * 200));
      const start = performance.now();
      const receipt = await w.call(next.envelope);
      samples.push(performance.now() - start);
      expect(receipt.outcome).toBe("ACCEPTED");
    }
    samples.sort((a, b) => a - b);
    const pick = (q: number): string =>
      (samples[Math.min(samples.length - 1, Math.floor(q * samples.length))] ?? 0).toFixed(2);
    const mean = (samples.reduce((a, b) => a + b, 0) / samples.length).toFixed(2);
    console.info(
      `CHUNK_TIMING n=${String(count)} points/chunk=20 mean=${mean}ms p50=${pick(0.5)}ms p95=${pick(0.95)}ms p99=${pick(0.99)}ms max=${(samples.at(-1) ?? 0).toFixed(2)}ms`,
    );
    expect(
      await w.count(`SELECT count(*) AS n FROM stroke_chunks WHERE stroke_id = $1`, [strokeId]),
    ).toBe(count);
  });
});
