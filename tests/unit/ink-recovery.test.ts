import { newId, type OperationEnvelope, type Receipt, type Uuid } from "@cboard/contracts";
import {
  FaultyBackend,
  InkJournal,
  MAX_BOARD_REISSUES,
  MemoryBackend,
  StrokeSyncEngine,
  chunkDigest,
  type EnvelopeBuilder,
  type InkPoint,
  type InkServerPort,
  type JournalBackend,
  type NewStroke,
  type OutboxEntry,
  type ServerChunk,
  type ServerStrokeView,
  type StoredChunk,
} from "@cboard/ink";
import { describe, expect, it } from "vitest";

/**
 * Recovery of queued envelopes that still carry a Board precondition (INV-2). The simulated
 * server keeps one idempotency record per key and answers a moved Board with a terminal
 * CONFLICTED STALE_PRECONDITION, as the operation service does.
 */
const boardId = newId();

const base: EnvelopeBuilder = {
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
const legacy: EnvelopeBuilder = {
  build: (d) =>
    base.build({
      ...d,
      targets: [...d.targets, { kind: "Board", id: boardId, expected_revision: 1 }],
    }),
};

type AppendPayload = {
  stroke_id: string;
  chunk: { id: string; index: number; digest: string; points: InkPoint[] };
};

class SimServer implements InkServerPort {
  boardRevision = 1;
  readonly held: ServerChunk[] = [];
  readonly recorded = new Map<string, Receipt>();
  readonly applied: string[] = [];
  /** Every body that reached the server, in order. */
  readonly bodies: string[] = [];
  /** Forces a stale answer in which the Stroke (not only the Board) moved. */
  staleStroke = false;

  submit(body: string): Promise<Receipt> {
    this.bodies.push(body);
    const env = JSON.parse(body) as OperationEnvelope<AppendPayload>;
    const prior = this.recorded.get(env.idempotency_key);
    if (prior) return Promise.resolve(prior);
    const strokeId = env.payload.stroke_id as Uuid;
    const stale = (stroke: number | null): Receipt => ({
      outcome: "CONFLICTED",
      operation_id: env.operation_id,
      reason_code: "STALE_PRECONDITION",
      current_revisions: [
        { kind: "Stroke", id: strokeId, revision: stroke },
        { kind: "Board", id: boardId, revision: this.boardRevision },
      ],
    });
    const board = env.targets.find((t) => t.kind === "Board");
    const stroke = env.targets.find((t) => t.kind === "Stroke");
    const revision = this.held.length === 0 ? null : this.held.length;
    let receipt: Receipt;
    if (this.staleStroke) {
      receipt = stale(99);
    } else if (board && board.expected_revision !== this.boardRevision) {
      receipt = stale(revision);
    } else if (stroke?.expected_revision !== revision) {
      receipt = stale(revision);
    } else {
      const c = env.payload.chunk;
      this.held.push({ id: c.id, index: c.index, digest: c.digest, points: c.points });
      this.applied.push(env.idempotency_key);
      receipt = { outcome: "ACCEPTED", operation_id: env.operation_id } as Receipt;
    }
    this.recorded.set(env.idempotency_key, receipt);
    return Promise.resolve(receipt);
  }

  stroke(): Promise<ServerStrokeView | null> {
    if (this.held.length === 0) return Promise.resolve(null);
    return Promise.resolve({
      revision: this.held.length,
      board_id: boardId,
      pointer_type: "pen",
      coordinate_space: "board",
      end_state: "open",
      chunks: this.held.map((c) => ({ id: c.id, index: c.index, digest: c.digest })),
    });
  }

  chunks(): Promise<ServerChunk[]> {
    return Promise.resolve([]);
  }
}

const journalOver = (backend: JournalBackend, builder: EnvelopeBuilder) =>
  new InkJournal(backend, { scope: { boardId, frameId: null }, builder });

async function queue(backend: JournalBackend, builder: EnvelopeBuilder, n: number) {
  const journal = journalOver(backend, builder);
  const s: NewStroke = { stroke_id: newId(), pointer_type: "pen", coordinate_space: "board" };
  for (let index = 0; index < n; index++) {
    const points: InkPoint[] = [{ x: index, y: 1, t: index, pressure: 0.5 }];
    const chunk: StoredChunk = {
      stroke_id: s.stroke_id,
      index,
      id: newId(),
      points,
      digest: await chunkDigest(points),
    };
    await journal.append(s, chunk, null);
  }
  return s;
}

const upgraded = (backend: JournalBackend, server: SimServer) => {
  const journal = journalOver(backend, base);
  return { journal, engine: new StrokeSyncEngine(journal, server) };
};

const kinds = (json: string | null) =>
  (JSON.parse(json ?? "null") as OperationEnvelope).targets.map((t) => t.kind);

describe("legacy Board-bound recovery (INV-2)", () => {
  it("INK_recovery_rederives_every_queued_chunk_once_and_keeps_originals", async () => {
    const backend = new MemoryBackend();
    const s = await queue(backend, legacy, 3);
    const before = await journalOver(backend, base).outbox(s.stroke_id);
    const server = new SimServer();
    server.boardRevision = 2;
    const { journal, engine } = upgraded(backend, server);

    const [outcome] = await engine.syncAll();
    expect(outcome).toMatchObject({ status: "synced", retry: false });
    const after = await journal.outbox(s.stroke_id);
    expect(after.map((e) => e.state)).toEqual(["confirmed", "confirmed", "confirmed"]);
    after.forEach((e, i) => {
      const was = before[i] as OutboxEntry;
      expect(e.generation).toBe(1);
      expect(e.superseded_keys).toEqual([was.idempotency_key]);
      expect(e.idempotency_key).toBe(`${was.idempotency_key ?? ""}:g1`);
      expect(e.original_envelope_json).toBe(was.envelope_json);
      expect(kinds(e.envelope_json)).toEqual(["Stroke"]);
    });
    expect(server.applied).toEqual(after.map((e) => e.idempotency_key));
    expect((await journal.syncRecord(s.stroke_id))?.quarantine).toBeNull();
  });

  it("INK_recovery_is_idempotent_across_repeated_passes", async () => {
    const backend = new MemoryBackend();
    const s = await queue(backend, legacy, 2);
    const server = new SimServer();
    server.boardRevision = 2;
    const { journal, engine } = upgraded(backend, server);
    await engine.syncAll();
    const settled = await journal.outbox(s.stroke_id);
    const sentBefore = server.bodies.length;
    await engine.syncAll({ reconcile: true });
    await engine.syncAll();
    expect(await journal.outbox(s.stroke_id)).toEqual(settled);
    expect(server.bodies).toHaveLength(sentBefore);
  });

  it("INK_recovery_survives_a_crash_before_the_replacement_commits", async () => {
    const backend = new MemoryBackend();
    const s = await queue(backend, legacy, 1);
    const [original] = await journalOver(backend, base).outbox(s.stroke_id);
    const server = new SimServer();
    server.boardRevision = 2;
    const faulty = new FaultyBackend(backend);
    const crashing = upgraded(faulty, server);
    faulty.crashBeforeCommit = 1;
    await expect(crashing.engine.syncStroke(s.stroke_id)).rejects.toThrow("before commit");
    expect(await crashing.journal.outbox(s.stroke_id)).toEqual([original]);

    const next = upgraded(backend, server);
    expect(await next.engine.syncStroke(s.stroke_id)).toMatchObject({ status: "synced" });
    expect((await next.journal.outbox(s.stroke_id))[0]).toMatchObject({ generation: 1 });
  });

  it("INK_recovery_survives_a_crash_after_the_replacement_commits", async () => {
    const backend = new MemoryBackend();
    const s = await queue(backend, legacy, 1);
    const [original] = await journalOver(backend, base).outbox(s.stroke_id);
    const server = new SimServer();
    server.boardRevision = 2;
    const faulty = new FaultyBackend(backend);
    const crashing = upgraded(faulty, server);
    faulty.crashAfterCommit = 1;
    await expect(crashing.engine.syncStroke(s.stroke_id)).rejects.toThrow("after commit");
    const [mid] = await crashing.journal.outbox(s.stroke_id);
    expect(mid).toMatchObject({ generation: 1, state: "pending" });
    expect(mid?.original_envelope_json).toBe(original?.envelope_json);

    const next = upgraded(backend, server);
    expect(await next.engine.syncStroke(s.stroke_id)).toMatchObject({ status: "synced" });
    const [done] = await next.journal.outbox(s.stroke_id);
    expect(done).toMatchObject({ generation: 1, state: "confirmed" });
    expect(done?.idempotency_key).toBe(mid?.idempotency_key);
    expect(server.applied).toEqual([mid?.idempotency_key]);
  });

  it("INK_concurrent_recovery_creates_one_replacement", async () => {
    const backend = new MemoryBackend();
    const s = await queue(backend, legacy, 2);
    const server = new SimServer();
    server.boardRevision = 2;
    const a = upgraded(backend, server);
    const b = upgraded(backend, server);
    const [x, y] = await Promise.all([
      a.engine.syncStroke(s.stroke_id),
      b.engine.syncStroke(s.stroke_id),
    ]);
    expect([x.status, y.status]).toEqual(["synced", "synced"]);
    for (const e of await a.journal.outbox(s.stroke_id)) {
      expect(e.generation).toBe(1);
      expect(e.superseded_keys).toHaveLength(1);
    }
    expect(server.applied).toHaveLength(2);
    expect(new Set(server.applied).size).toBe(2);
  });

  it("INK_recovery_loses_the_compare_and_set_when_the_entry_already_moved", async () => {
    const backend = new MemoryBackend();
    const s = await queue(backend, legacy, 1);
    const journal = journalOver(backend, base);
    const [entry] = await journal.outbox(s.stroke_id);
    const seen = { idempotency_key: entry?.idempotency_key ?? null, generation: 0 };
    expect(await journal.reissueBoardBoundAppend(s.stroke_id, 0, seen)).toBe(true);
    expect(await journal.reissueBoardBoundAppend(s.stroke_id, 0, seen)).toBe(false);
    expect((await journal.outbox(s.stroke_id))[0]?.generation).toBe(1);
  });

  it("INK_recovery_generations_are_capped", async () => {
    const backend = new MemoryBackend();
    const s = await queue(backend, legacy, 1);
    const journal = journalOver(backend, base);
    const [entry] = await journal.outbox(s.stroke_id);
    await backend.run(["outbox"], "rw", (tx) =>
      tx.put("outbox", { ...(entry as OutboxEntry), generation: MAX_BOARD_REISSUES }),
    );
    expect(await journal.reissueBoardBoundAppend(s.stroke_id, 0)).toBe(false);
  });

  it("INK_recovery_never_reissues_a_chunk_the_server_already_holds", async () => {
    const backend = new MemoryBackend();
    const s = await queue(backend, legacy, 1);
    const server = new SimServer();
    server.boardRevision = 2;
    const { journal, engine } = upgraded(backend, server);
    const [original] = await journal.outbox(s.stroke_id);
    const [chunk] = await journal.chunks(s.stroke_id);
    // The reconcile read sees nothing; the guard's own fresh read finds the chunk applied.
    const view = (n: number): ServerStrokeView => ({
      revision: n,
      board_id: boardId,
      pointer_type: "pen",
      coordinate_space: "board",
      end_state: "open",
      chunks: n === 0 ? [] : [{ id: chunk?.id ?? "", index: 0, digest: chunk?.digest ?? "" }],
    });
    let reads = 0;
    server.stroke = () => Promise.resolve(++reads === 1 ? null : view(1));
    const outcome = await engine.syncStroke(s.stroke_id);
    expect(outcome.status).toBe("pending");
    expect(await journal.outbox(s.stroke_id)).toEqual([original]);
    expect(server.applied).toEqual([]);
  });

  it("INK_non_board_stale_is_pending_not_quarantined_and_not_reissued", async () => {
    const backend = new MemoryBackend();
    const s = await queue(backend, base, 1);
    const server = new SimServer();
    server.staleStroke = true;
    const { journal, engine } = upgraded(backend, server);
    const [original] = await journal.outbox(s.stroke_id);
    const outcome = await engine.syncStroke(s.stroke_id);
    expect(outcome).toMatchObject({ status: "pending", retry: true });
    expect(outcome.detail).toMatch(/STALE_PRECONDITION/);
    expect((await journal.syncRecord(s.stroke_id))?.status).toBe("active");
    expect(await journal.outbox(s.stroke_id)).toEqual([original]);
    expect(server.bodies).toHaveLength(1);
  });

  it("INK_stroke_and_board_both_stale_is_not_a_board_only_recovery", async () => {
    const backend = new MemoryBackend();
    const s = await queue(backend, legacy, 1);
    const server = new SimServer();
    server.boardRevision = 2;
    server.staleStroke = true;
    const { journal, engine } = upgraded(backend, server);
    const outcome = await engine.syncStroke(s.stroke_id);
    expect(outcome).toMatchObject({ status: "pending", retry: true });
    expect((await journal.outbox(s.stroke_id))[0]?.generation).toBeUndefined();
  });
});
