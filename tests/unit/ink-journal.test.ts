import { newId, type OperationEnvelope } from "@cboard/contracts";
import {
  FakeIndexedDb,
  FaultyBackend,
  IdbBackend,
  InkJournal,
  InvariantError,
  MemoryBackend,
  StrokeRecorder,
  chunkDigest,
  countViolations,
  isBoardBound,
  installFakeKeyRange,
  summarizeLatency,
  type EnvelopeBuilder,
  type InkPoint,
  type JournalBackend,
  type NewStroke,
  type OutboxEntry,
  type StoredChunk,
} from "@cboard/ink";
import { afterEach, describe, expect, it, vi } from "vitest";

const boardId = newId();
const builder: EnvelopeBuilder = {
  build: (d) => ({
    operation_id: d.operation_id,
    workspace_id: newId(),
    name: d.name,
    actor: { kind: "human", id: newId(), job_id: null },
    on_behalf_of: newId(),
    authz_context: { action: "apply", policy_ref: null, approval_id: null, grant_ref: null },
    targets: d.targets,
    causation: { job_id: null, operation_id: null },
    idempotency_key: d.idempotency_key,
    lease: null,
    payload: d.payload,
  }),
};

const journalOver = (backend: JournalBackend, clock?: () => number) =>
  new InkJournal(backend, {
    scope: { boardId, frameId: null },
    builder,
    ...(clock ? { clock } : {}),
  });

const pts = (n: number, t0 = 0): InkPoint[] =>
  Array.from({ length: n }, (_, i) => ({ x: i, y: i * 2, t: t0 + i, pressure: i % 2 ? 0.7 : 0.3 }));

async function chunkOf(strokeId: string, index: number, n = 3): Promise<StoredChunk> {
  const points = pts(n, index * 100);
  return {
    stroke_id: strokeId,
    index,
    id: newId(),
    points,
    digest: await chunkDigest(points),
  };
}

const stroke = (): NewStroke => ({
  stroke_id: newId(),
  pointer_type: "pen",
  coordinate_space: "board",
});

describe("InkJournal atomic persistence", () => {
  it("INK_chunk_and_envelope_commit_in_one_transaction", async () => {
    const backend = new MemoryBackend();
    const journal = journalOver(backend);
    const s = stroke();
    const c = await chunkOf(s.stroke_id, 0);
    await journal.append(s, c, null);
    const [entry] = await journal.outbox(s.stroke_id);
    expect(entry).toMatchObject({ index: 0, chunk_id: c.id, digest: c.digest, state: "pending" });
    const envelope = JSON.parse(entry?.envelope_json ?? "null") as OperationEnvelope;
    expect(envelope.name).toBe("AppendStrokeChunk");
    expect(envelope.idempotency_key).toBe(entry?.idempotency_key);
    expect(envelope.targets[0]).toMatchObject({ kind: "Stroke", expected_revision: null });
    expect((await journal.syncRecord(s.stroke_id))?.confirmed_chunks).toBe(0);
  });

  it("INK_crash_before_commit_persists_nothing_and_retry_is_clean", async () => {
    const faulty = new FaultyBackend(new MemoryBackend());
    const journal = journalOver(faulty);
    const s = stroke();
    const c = await chunkOf(s.stroke_id, 0);
    faulty.crashBeforeCommit = 1;
    await expect(journal.append(s, c, null)).rejects.toThrow("injected crash before commit");
    expect(await journal.chunks(s.stroke_id)).toEqual([]);
    expect(await journal.outbox(s.stroke_id)).toEqual([]);
    expect(await journal.syncRecord(s.stroke_id)).toBeUndefined();
    expect(await journal.stroke(s.stroke_id)).toBeNull();
    await journal.append(s, c, null);
    expect(await journal.outbox(s.stroke_id)).toHaveLength(1);
  });

  it("INK_retry_after_ambiguous_commit_keeps_the_original_envelope_bytes", async () => {
    const faulty = new FaultyBackend(new MemoryBackend());
    const journal = journalOver(faulty);
    const s = stroke();
    const c = await chunkOf(s.stroke_id, 0);
    faulty.crashAfterCommit = 1;
    await expect(journal.append(s, c, null)).rejects.toThrow("injected crash after commit");
    const before = await journal.outbox(s.stroke_id);
    await journal.append(s, c, null);
    const after = await journal.outbox(s.stroke_id);
    expect(after).toEqual(before);
    expect(after).toHaveLength(1);
    expect(await journal.chunks(s.stroke_id)).toEqual([c]);
  });

  it("INK_stroke_uuid_is_stable_across_chunks_and_envelopes", async () => {
    const journal = journalOver(new MemoryBackend());
    const s = stroke();
    for (let i = 0; i < 3; i++) await journal.append(s, await chunkOf(s.stroke_id, i), null);
    const outbox = await journal.outbox(s.stroke_id);
    const ids = outbox.map(
      (e) =>
        (JSON.parse(e.envelope_json ?? "{}") as { payload: { stroke_id: string } }).payload
          .stroke_id,
    );
    expect(new Set(ids)).toEqual(new Set([s.stroke_id]));
    expect(new Set(outbox.map((e) => e.operation_id)).size).toBe(3);
    expect(outbox.map((e) => e.idempotency_key)).toEqual(
      [0, 1, 2].map((i) => `ink-append:${s.stroke_id}:${String(i)}`),
    );
    const second = JSON.parse(outbox[1]?.envelope_json ?? "{}") as OperationEnvelope;
    expect(second.targets[0]).toMatchObject({ expected_revision: 1 });
  });

  it("INK_adoption_is_all_or_nothing", async () => {
    const journal = journalOver(new MemoryBackend());
    const s = stroke();
    await journal.append(s, await chunkOf(s.stroke_id, 0), null);
    const good = await chunkOf(s.stroke_id, 1);
    const gap = await chunkOf(s.stroke_id, 3);
    await expect(journal.adopt(s.stroke_id, [good, gap], null)).rejects.toThrow(
      "does not continue the local sequence",
    );
    expect(await journal.chunks(s.stroke_id)).toHaveLength(1);
    expect((await journal.stroke(s.stroke_id))?.head.chunk_count).toBe(1);
    expect((await journal.syncRecord(s.stroke_id))?.confirmed_chunks).toBe(0);
    await journal.adopt(s.stroke_id, [good], null);
    expect(await journal.chunks(s.stroke_id)).toHaveLength(2);
    expect((await journal.syncRecord(s.stroke_id))?.confirmed_chunks).toBe(2);
  });
});

describe("seal intent", () => {
  it("INK_seal_intent_is_durable_without_an_envelope_until_built", async () => {
    const journal = journalOver(new MemoryBackend());
    const s = stroke();
    const c0 = await chunkOf(s.stroke_id, 0);
    const c1 = await chunkOf(s.stroke_id, 1);
    await journal.append(s, c0, null);
    await journal.append(s, c1, "completed");
    const intent = await journal.sealRecord(s.stroke_id);
    expect(intent).toMatchObject({
      state: "intent",
      end_state: "completed",
      expected_chunk_count: 2,
      last_chunk_digest: c1.digest,
      envelope_json: null,
    });
    const built = await journal.buildSeal(s.stroke_id, 7);
    const envelope = JSON.parse(built.envelope_json ?? "null") as OperationEnvelope;
    expect(envelope.targets[0]).toMatchObject({ kind: "Stroke", expected_revision: 7 });
    expect((await journal.buildSeal(s.stroke_id, 99)).envelope_json).toBe(built.envelope_json);
    await journal.discardSealEnvelope(s.stroke_id);
    const rebuilt = await journal.buildSeal(s.stroke_id, 9);
    expect(rebuilt.idempotency_key).not.toBe(built.idempotency_key);
    expect(rebuilt.operation_id).not.toBe(built.operation_id);
  });

  it("INK_recover_seals_open_strokes_interrupted_with_a_seal_intent", async () => {
    const journal = journalOver(new MemoryBackend());
    const s = stroke();
    await journal.append(s, await chunkOf(s.stroke_id, 0), null);
    expect(await journal.recover()).toEqual([s.stroke_id]);
    expect((await journal.stroke(s.stroke_id))?.head.end_state).toBe("interrupted");
    expect((await journal.sealRecord(s.stroke_id))?.end_state).toBe("interrupted");
  });
});

describe("count invariants", () => {
  it("INK_confirmed_never_decreases_and_never_exceeds_durable", async () => {
    const journal = journalOver(new MemoryBackend());
    const s = stroke();
    for (let i = 0; i < 3; i++) await journal.append(s, await chunkOf(s.stroke_id, i), null);
    await journal.confirmThrough(s.stroke_id, 2);
    await journal.confirmThrough(s.stroke_id, 1);
    expect((await journal.counts(s.stroke_id)).confirmed_chunks).toBe(2);
    await expect(journal.confirmThrough(s.stroke_id, 4)).rejects.toBeInstanceOf(InvariantError);
    expect((await journal.counts(s.stroke_id)).confirmed_chunks).toBe(2);
    const counts = await journal.assertInvariants(s.stroke_id);
    expect(counts).toMatchObject({ durable_chunks: 3, durable_points: 9, confirmed_points: 6 });
  });

  it("INK_recorder_captured_durable_confirmed_ordering", async () => {
    vi.useFakeTimers();
    try {
      const journal = journalOver(new MemoryBackend());
      const recorder = new StrokeRecorder(journal, {
        captured: (id, n) => {
          journal.noteCaptured(id, n);
        },
        error: (e) => {
          throw e instanceof Error ? e : new Error(String(e));
        },
      });
      expect(recorder.begin("pen")).toBe(true);
      recorder.points(pts(5));
      await vi.advanceTimersByTimeAsync(60);
      recorder.points(pts(4, 50));
      recorder.end("completed");
      await vi.advanceTimersByTimeAsync(10);
      await recorder.idle();
      const [id] = (await journal.strokes()).map((s) => s.head.stroke_id);
      const counts = await journal.assertInvariants(id ?? "");
      expect(counts.captured_points).toBe(9);
      expect(counts.durable_points).toBe(9);
      expect(counts.confirmed_points).toBe(0);
      expect(countViolations({ ...counts, captured_points: 3 })).toContain(
        "durable points exceed captured points",
      );
      expect(countViolations({ ...counts, confirmed_chunks: 99 })).toContain(
        "confirmed chunks exceed durable chunks",
      );
    } finally {
      vi.useRealTimers();
    }
  });
});

describe("latency", () => {
  it("INK_local_persist_latency_is_recorded_without_network", async () => {
    let now = 0;
    const journal = journalOver(new MemoryBackend(), () => (now += 5));
    const s = stroke();
    await journal.append(s, await chunkOf(s.stroke_id, 0), null);
    expect(journal.persistLatencyMs).toHaveLength(1);
    expect(journal.persistLatency()).toMatchObject({ n: 1 });
    expect(summarizeLatency([])).toEqual({ n: 0, p50: 0, p95: 0, max: 0 });
  });
});

describe("IdbBackend over the in-repo IndexedDB double", () => {
  let restore: (() => void) | null = null;
  afterEach(() => {
    restore?.();
    restore = null;
  });

  it("INK_idb_persists_across_reopen_and_aborts_whole_transactions", async () => {
    restore = installFakeKeyRange();
    const idb = new FakeIndexedDb();
    const first = await IdbBackend.open("ink-test", idb.asFactory());
    const journal = journalOver(first);
    const s = stroke();
    const c0 = await chunkOf(s.stroke_id, 0);
    await journal.append(s, c0, null);
    first.close();

    const reopened = journalOver(await IdbBackend.open("ink-test", idb.asFactory()));
    expect(await reopened.chunks(s.stroke_id)).toEqual([c0]);
    const [entry] = await reopened.outbox(s.stroke_id);
    expect(entry?.envelope_json).toContain(c0.id);

    // A duplicate chunk write with other content fails inside the transaction; nothing lands.
    const other = { ...(await chunkOf(s.stroke_id, 0)) };
    await expect(reopened.append(s, other, null)).rejects.toThrow();
    expect(await reopened.chunks(s.stroke_id)).toEqual([c0]);
    expect(await reopened.outbox(s.stroke_id)).toHaveLength(1);

    // Chunk 1 plus its envelope land together or not at all, even when the outbox add collides.
    const c1 = await chunkOf(s.stroke_id, 1);
    const stale: OutboxEntry = { ...(entry as OutboxEntry), index: 1 };
    const raw = await IdbBackend.open("ink-test", idb.asFactory());
    await raw.run(["outbox"], "rw", (tx) => tx.add("outbox", stale));
    await expect(reopened.append(s, c1, null)).rejects.toThrow();
    expect(await reopened.chunks(s.stroke_id)).toEqual([c0]);
    expect((await reopened.stroke(s.stroke_id))?.head.chunk_count).toBe(1);
  });

  it("INK_idb_seal_and_confirm_roundtrip", async () => {
    restore = installFakeKeyRange();
    const idb = new FakeIndexedDb();
    const journal = journalOver(await IdbBackend.open("ink-test-2", idb.asFactory()));
    const s = stroke();
    const c0 = await chunkOf(s.stroke_id, 0);
    await journal.append(s, c0, "completed");
    expect((await journal.sealRecord(s.stroke_id))?.state).toBe("intent");
    await journal.confirmThrough(s.stroke_id, 1);
    expect((await journal.pendingOutbox(s.stroke_id)).length).toBe(0);
    expect((await journal.syncRecord(s.stroke_id))?.confirmed_points).toBe(3);
    expect(journal.persistLatencyMs).toHaveLength(1);
  });
});

describe("InkJournal envelopes and board-bound re-derivation (INV-2)", () => {
  const kinds = (json: string | null) =>
    (JSON.parse(json ?? "null") as OperationEnvelope).targets.map((t) => t.kind);
  const withBoard: EnvelopeBuilder = {
    build: (d) =>
      builder.build({
        ...d,
        targets: [...d.targets, { kind: "Board", id: boardId, expected_revision: 1 }],
      }),
  };

  it("INK_envelopes_are_cut_without_a_board_precondition", async () => {
    const journal = journalOver(new MemoryBackend());
    const s = stroke();
    await journal.append(s, await chunkOf(s.stroke_id, 0), "completed");
    const [entry] = await journal.outbox(s.stroke_id);
    expect(kinds(entry?.envelope_json ?? null)).toEqual(["Stroke"]);
    const seal = await journal.buildSeal(s.stroke_id, 1);
    expect(kinds(seal.envelope_json)).toEqual(["Stroke"]);
    expect(isBoardBound(entry?.envelope_json ?? null)).toBe(false);
    expect(await journal.reissueBoardBoundAppend(s.stroke_id, 0)).toBe(false);
  });

  it("INK_board_bound_append_is_rederived_under_a_new_key_with_identical_ink", async () => {
    const backend = new MemoryBackend();
    const old = new InkJournal(backend, { scope: { boardId, frameId: null }, builder: withBoard });
    const s = stroke();
    const c0 = await chunkOf(s.stroke_id, 0);
    await old.append(s, c0, null);
    const [before] = await old.outbox(s.stroke_id);
    expect(isBoardBound(before?.envelope_json ?? null)).toBe(true);

    const journal = journalOver(backend);
    expect(await journal.reissueBoardBoundAppend(s.stroke_id, 0)).toBe(true);
    const [after] = await journal.outbox(s.stroke_id);
    const was = JSON.parse(before?.envelope_json ?? "null") as OperationEnvelope;
    const now = JSON.parse(after?.envelope_json ?? "null") as OperationEnvelope;
    expect(now.idempotency_key).toBe(`${was.idempotency_key}:g1`);
    expect(now.operation_id).not.toBe(was.operation_id);
    expect(now.payload).toEqual(was.payload);
    expect(kinds(after?.envelope_json ?? null)).toEqual(["Stroke"]);
    expect(after).toMatchObject({
      generation: 1,
      superseded_keys: [was.idempotency_key],
      state: "pending",
      digest: c0.digest,
    });
    // Original ink is untouched, and a second call has nothing left to re-derive.
    expect(await journal.chunks(s.stroke_id)).toEqual([c0]);
    expect(await journal.reissueBoardBoundAppend(s.stroke_id, 0)).toBe(false);
  });

  it("INK_confirmed_board_bound_append_is_never_rederived", async () => {
    const backend = new MemoryBackend();
    const old = new InkJournal(backend, { scope: { boardId, frameId: null }, builder: withBoard });
    const s = stroke();
    await old.append(s, await chunkOf(s.stroke_id, 0), null);
    await old.confirmThrough(s.stroke_id, 1);
    expect(await old.reissueBoardBoundAppend(s.stroke_id, 0)).toBe(false);
  });
});
