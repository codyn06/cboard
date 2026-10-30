import { newId, type OperationEnvelope, type Uuid } from "@cboard/contracts";
import { chunkDigest as browserDigest, type SealRecord } from "@cboard/ink";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { World } from "./harness.js";
import {
  at,
  draw,
  makeChunk,
  newClient,
  newStroke,
  points,
  restart,
  serverChunkRows,
  legacyBoardBuilder,
  worldBuilder,
} from "./ink-helpers.js";

let w: World;
let boardId: Uuid;
beforeAll(async () => {
  w = await World.create();
  boardId = await w.seedBoard();
});
afterAll(async () => {
  await w.close();
});

describe("ink client sync against the real OperationService", () => {
  it("INK_sync_chunks_then_seal_with_separate_latencies", async () => {
    const c = newClient(w, boardId);
    const s = newStroke();
    const chunks = await draw(c, s, 3, "completed");
    const [outcome] = await c.engine.syncAll();
    expect(outcome).toMatchObject({ status: "synced", retry: false });

    const head = await w.head("Stroke", s.stroke_id as Uuid);
    expect(head.content["end_state"]).toBe("completed");
    expect(head.revision).toBe(4);
    const rows = await serverChunkRows(w, s.stroke_id);
    expect(rows.map((r) => r.digest)).toEqual(chunks.map((x) => x.digest));

    const counts = await c.journal.assertInvariants(s.stroke_id);
    expect(counts).toMatchObject({ durable_chunks: 3, confirmed_chunks: 3 });
    expect((await c.journal.sealRecord(s.stroke_id))?.state).toBe("confirmed");
    // Local persistence and network acknowledgment are measured separately.
    expect(c.journal.persistLatency().n).toBe(3);
    expect(c.engine.networkLatency().n).toBe(4);
  });

  it("T1_crash_between_persist_and_send", async () => {
    const c = newClient(w, boardId);
    const s = newStroke();
    await draw(c, s, 2);
    const stored = (await c.journal.outbox(s.stroke_id)).map((e) => e.envelope_json);
    // The tab dies after the chunks are durable and before anything was sent.
    expect(c.port.bodies).toEqual([]);
    expect(
      await w.count(`SELECT count(*) FROM stroke_chunks WHERE stroke_id = $1`, [s.stroke_id]),
    ).toBe(0);

    const after = restart(w, boardId, c);
    expect((await after.engine.syncAll({ reconcile: true }))[0]).toMatchObject({
      status: "synced",
    });
    expect(after.port.bodies).toEqual(stored);
    expect((await serverChunkRows(w, s.stroke_id)).length).toBe(2);
  });

  it("INK_lost_ack_replays_identical_bytes_and_counts_as_success", async () => {
    const c = newClient(w, boardId);
    const s = newStroke();
    await draw(c, s, 1);
    c.port.dropAcks = 1;
    expect((await c.engine.syncAll())[0]).toMatchObject({ status: "pending", retry: true });
    expect((await c.journal.counts(s.stroke_id)).confirmed_chunks).toBe(0);

    expect((await c.engine.syncAll())[0]).toMatchObject({ status: "synced" });
    expect(c.port.bodies).toHaveLength(2);
    expect(c.port.bodies[1]).toBe(c.port.bodies[0]);
    expect((await serverChunkRows(w, s.stroke_id)).length).toBe(1);
    expect((await w.head("Stroke", s.stroke_id as Uuid)).revision).toBe(1);
    expect((await c.journal.counts(s.stroke_id)).confirmed_chunks).toBe(1);
  });

  it("INK_lost_ack_after_restart_reconciles_without_resubmitting", async () => {
    const c = newClient(w, boardId);
    const s = newStroke();
    await draw(c, s, 3);
    // The server accepted chunks 0 and 1; the acks (and the process) were lost.
    for (const e of (await c.journal.outbox(s.stroke_id)).slice(0, 2)) {
      await w.ok(JSON.parse(e.envelope_json ?? "null"));
    }
    const after = restart(w, boardId, c);
    expect((await after.engine.syncAll({ reconcile: true }))[0]).toMatchObject({
      status: "synced",
    });
    expect(after.port.bodies).toHaveLength(1);
    expect((await after.journal.counts(s.stroke_id)).confirmed_chunks).toBe(3);
    expect((await serverChunkRows(w, s.stroke_id)).length).toBe(3);
  });

  it("INK_local_ahead_recovery_sends_only_the_missing_chunks_in_order", async () => {
    const c = newClient(w, boardId);
    const s = newStroke();
    await draw(c, s, 2);
    await c.engine.syncAll();
    await draw(c, s, 3, null, 2);

    const after = restart(w, boardId, c);
    await after.engine.syncAll({ reconcile: true });
    expect(after.port.bodies).toHaveLength(3);
    const indexes = after.port.bodies.map(
      (b) => (JSON.parse(b) as { payload: { chunk: { index: number } } }).payload.chunk.index,
    );
    expect(indexes).toEqual([2, 3, 4]);
    expect((await serverChunkRows(w, s.stroke_id)).length).toBe(5);
  });

  it("INK_retry_envelope_is_byte_identical_across_failures", async () => {
    const c = newClient(w, boardId);
    const s = newStroke();
    await draw(c, s, 1);
    c.port.failBefore = 2;
    await c.engine.syncAll();
    await c.engine.syncAll();
    await c.engine.syncAll();
    expect(c.port.bodies).toHaveLength(3);
    expect(new Set(c.port.bodies).size).toBe(1);
    const envelope = JSON.parse(c.port.bodies[0] ?? "null") as OperationEnvelope;
    expect(envelope.idempotency_key).toBe(`ink-append:${s.stroke_id}:0`);
  });
});

describe("server-ahead adoption", () => {
  it("INK_server_ahead_chunks_are_verified_then_adopted_atomically", async () => {
    const a = newClient(w, boardId);
    const s = newStroke();
    const chunks = await draw(a, s, 3);
    await a.engine.syncAll();

    // Device B only ever saw chunk 0.
    const b = newClient(w, boardId);
    await b.journal.append(s, at(chunks, 0), null);
    await b.journal.confirmThrough(s.stroke_id, 1);
    const [outcome] = await b.engine.syncAll({ reconcile: true });
    expect(outcome).toMatchObject({ status: "synced" });
    expect(b.port.bodies).toEqual([]);

    const mine = await b.journal.chunks(s.stroke_id);
    expect(mine.map((c) => c.id)).toEqual(chunks.map((c) => c.id));
    expect(mine.map((c) => c.points)).toEqual(chunks.map((c) => c.points));
    expect((await b.journal.stroke(s.stroke_id))?.head.chunk_count).toBe(3);
    expect(await b.journal.assertInvariants(s.stroke_id)).toMatchObject({
      confirmed_chunks: 3,
      durable_chunks: 3,
    });
  });

  it("INK_server_ahead_adopts_nothing_when_one_chunk_fails_verification", async () => {
    const a = newClient(w, boardId);
    const s = newStroke();
    const chunks = await draw(a, s, 3);
    await a.engine.syncAll();

    const b = newClient(w, boardId);
    await b.journal.append(s, at(chunks, 0), null);
    b.port.tamperChunks = (fetched) =>
      fetched.map((c) =>
        c.index === 2 ? { ...c, points: c.points.map((p) => ({ ...p, x: p.x + 1 })) } : c,
      );
    const [outcome] = await b.engine.syncAll({ reconcile: true });
    expect(outcome).toMatchObject({ status: "quarantined" });
    const rec = await b.journal.syncRecord(s.stroke_id);
    expect(rec?.quarantine?.reason).toBe("server_ahead_unverified");
    // Chunk 1 verified fine but was not adopted: all or nothing.
    expect((await b.journal.chunks(s.stroke_id)).map((c) => c.index)).toEqual([0]);
    expect((await b.journal.stroke(s.stroke_id))?.head.chunk_count).toBe(1);
  });

  it("INK_server_ahead_with_a_locally_sealed_stroke_is_a_count_conflict", async () => {
    const a = newClient(w, boardId);
    const s = newStroke();
    const chunks = await draw(a, s, 3);
    await a.engine.syncAll();

    const b = newClient(w, boardId);
    await b.journal.append(s, at(chunks, 0), null);
    await b.journal.append(s, at(chunks, 1), "completed");
    await b.journal.confirmThrough(s.stroke_id, 2);
    const [outcome] = await b.engine.syncAll({ reconcile: true });
    expect(outcome).toMatchObject({ status: "quarantined" });
    expect((await b.journal.syncRecord(s.stroke_id))?.quarantine?.reason).toBe(
      "server_ahead_unadoptable",
    );
    expect((await w.head("Stroke", s.stroke_id as Uuid)).content["end_state"]).toBe("open");
  });
});

describe("seal", () => {
  it("INK_seal_after_reconnect_uses_the_servers_current_revision", async () => {
    const c = newClient(w, boardId);
    const s = newStroke();
    await draw(c, s, 2);
    await c.engine.syncAll();
    // Offline: the seal intent is durable, with no envelope and no network.
    await c.journal.seal(s.stroke_id, "interrupted");
    const intent = await c.journal.sealRecord(s.stroke_id);
    expect(intent).toMatchObject({ state: "intent", envelope_json: null });

    const after = restart(w, boardId, c);
    expect((await after.engine.syncAll({ reconcile: true }))[0]).toMatchObject({
      status: "synced",
    });
    const sent = JSON.parse(after.port.bodies.at(-1) ?? "null") as OperationEnvelope;
    expect(sent.name).toBe("SealStroke");
    expect(sent.targets[0]).toMatchObject({ kind: "Stroke", expected_revision: 2 });
    const head = await w.head("Stroke", s.stroke_id as Uuid);
    expect(head).toMatchObject({ revision: 3 });
    expect(head.content["end_state"]).toBe("interrupted");
  });

  it("INK_stale_seal_revision_is_rebuilt_with_a_fresh_key", async () => {
    const c = newClient(w, boardId);
    // The stored seal envelope carries a revision that went stale.
    const t = newStroke();
    await draw(c, t, 2, "completed");
    for (const e of await c.journal.pendingOutbox(t.stroke_id)) {
      await w.ok(JSON.parse(e.envelope_json ?? "null"));
    }
    await c.journal.confirmThrough(t.stroke_id, 2);
    const stale = await c.journal.buildSeal(t.stroke_id, 1);
    const outcome = await c.engine.syncStroke(t.stroke_id);
    expect(outcome).toMatchObject({ status: "synced" });
    const sent = c.port.bodies.map((b) => JSON.parse(b) as OperationEnvelope);
    const seals = sent.filter((e) => e.name === "SealStroke");
    expect(seals.map((e) => e.targets[0]?.expected_revision)).toEqual([1, 2]);
    expect(seals[1]?.idempotency_key).not.toBe(stale.idempotency_key);
    expect((await w.head("Stroke", t.stroke_id as Uuid)).content["end_state"]).toBe("completed");
  });

  it("INK_seal_digest_conflict_quarantines_without_changing_the_server", async () => {
    const c = newClient(w, boardId);
    const s = newStroke();
    await draw(c, s, 2, "completed");
    for (const e of await c.journal.pendingOutbox(s.stroke_id)) {
      await w.ok(JSON.parse(e.envelope_json ?? "null"));
    }
    await c.journal.confirmThrough(s.stroke_id, 2);
    const wrong = await browserDigest(points(1, 999));
    await c.backend.run(["seals"], "rw", async (tx) => {
      const seal = await tx.get<SealRecord>("seals", s.stroke_id);
      await tx.put("seals", { ...(seal as SealRecord), last_chunk_digest: wrong });
    });
    const outcome = await c.engine.syncStroke(s.stroke_id);
    expect(outcome).toMatchObject({ status: "quarantined" });
    expect((await c.journal.syncRecord(s.stroke_id))?.quarantine?.reason).toBe("digest_diverged");
    expect((await w.head("Stroke", s.stroke_id as Uuid)).content["end_state"]).toBe("open");
  });

  it("INK_identical_server_seal_is_accepted_as_success", async () => {
    const a = newClient(w, boardId);
    const b = newClient(w, boardId);
    const s = newStroke();
    const chunks = await draw(a, s, 2, "completed");
    await a.engine.syncAll();
    for (const c of chunks) await b.journal.append(s, c, c.index === 1 ? "completed" : null);
    const [outcome] = await b.engine.syncAll({ reconcile: true });
    expect(outcome).toMatchObject({ status: "synced" });
    expect((await b.journal.sealRecord(s.stroke_id))?.state).toBe("confirmed");
  });

  it("INK_terminal_conflict_is_quarantined_and_local_end_state_is_kept", async () => {
    const a = newClient(w, boardId);
    const b = newClient(w, boardId);
    const s = newStroke();
    const chunks = await draw(a, s, 2, "completed");
    await a.engine.syncAll();
    for (const c of chunks) await b.journal.append(s, c, c.index === 1 ? "interrupted" : null);
    const [outcome] = await b.engine.syncAll({ reconcile: true });
    expect(outcome).toMatchObject({ status: "quarantined" });
    const rec = await b.journal.syncRecord(s.stroke_id);
    expect(rec?.quarantine?.reason).toBe("terminal_conflict");
    expect(rec?.server_end_state).toBe("completed");
    expect((await b.journal.stroke(s.stroke_id))?.head.end_state).toBe("interrupted");
    expect((await w.head("Stroke", s.stroke_id as Uuid)).content["end_state"]).toBe("completed");
  });
});

describe("divergence and quarantine", () => {
  it("INK_diverged_stroke_is_quarantined_and_exported_without_rewriting_ink", async () => {
    const a = newClient(w, boardId);
    const b = newClient(w, boardId);
    const s = newStroke();
    const first = await makeChunk(s.stroke_id, 0);
    await a.journal.append(s, first, null);
    await a.journal.append(s, await makeChunk(s.stroke_id, 1, points(4, 111)), null);
    await a.engine.syncAll();

    await b.journal.append(s, first, null);
    const mine = await makeChunk(s.stroke_id, 1, points(4, 222));
    await b.journal.append(s, mine, null);
    const before = await b.journal.chunks(s.stroke_id);
    const serverBefore = await serverChunkRows(w, s.stroke_id);

    const [outcome] = await b.engine.syncAll();
    expect(outcome).toMatchObject({ status: "quarantined", retry: false });
    const rec = await b.journal.syncRecord(s.stroke_id);
    expect(rec?.quarantine?.reason).toBe("chunk_diverged");

    // INV-2: local original ink is byte-for-byte what was captured; the server is unchanged.
    expect(await b.journal.chunks(s.stroke_id)).toEqual(before);
    expect(await serverChunkRows(w, s.stroke_id)).toEqual(serverBefore);

    const bundle = await b.journal.exportQuarantine(s.stroke_id);
    expect(bundle.format).toBe("cboard.ink.quarantine.v1");
    expect(bundle.chunks).toEqual(before);
    expect(bundle.chunks[1]?.points).toEqual(mine.points);
    expect(bundle.sync.status).toBe("quarantined");
    expect(bundle.outbox).toHaveLength(2);

    // Quarantined strokes are skipped, and capture can still add ink locally.
    const bodies = b.port.bodies.length;
    expect((await b.engine.syncAll()).length).toBe(0);
    expect(b.port.bodies).toHaveLength(bodies);
    expect((await b.journal.assertInvariants(s.stroke_id)).confirmed_chunks).toBeLessThanOrEqual(1);
  });

  it("INK_server_holding_fewer_chunks_than_it_acknowledged_is_quarantined", async () => {
    const c = newClient(w, boardId);
    const s = newStroke();
    await draw(c, s, 1);
    // Pretend a prior session was acknowledged for two chunks the server does not hold.
    await draw(c, s, 1, null, 1);
    await c.journal.confirmThrough(s.stroke_id, 2);
    const [outcome] = await c.engine.syncAll({ reconcile: true });
    expect(outcome).toMatchObject({ status: "quarantined" });
    expect((await c.journal.syncRecord(s.stroke_id))?.quarantine?.reason).toBe(
      "server_behind_confirmed",
    );
    expect((await c.journal.chunks(s.stroke_id)).length).toBe(2);
  });

  it("INK_rejected_operation_is_terminal_not_retried_forever", async () => {
    // A second chunk whose envelope restates the stroke's metadata differently can never succeed.
    const base = worldBuilder(w);
    const c = newClient(w, boardId, undefined, {
      build: (draft) => {
        const built = base.build(draft);
        const payload = built.payload as { coordinate_space: string; chunk: { index: number } };
        return payload.chunk.index === 0
          ? built
          : { ...built, payload: { ...payload, coordinate_space: "elsewhere" } };
      },
    });
    const s = newStroke();
    await draw(c, s, 2);
    const [outcome] = await c.engine.syncAll();
    expect(outcome).toMatchObject({ status: "quarantined", retry: false });
    expect((await c.journal.syncRecord(s.stroke_id))?.quarantine?.reason).toMatch(
      /rejected|unresolved/,
    );
    expect(c.port.bodies.length).toBeLessThanOrEqual(9);
    expect((await c.journal.chunks(s.stroke_id)).length).toBe(2);
  });
});

describe("offline ink across unrelated board edits (INV-2)", () => {
  /** Revises the Board as a fixture: any unrelated edit moves its revision, never the ink's. */
  async function editBoard(id: Uuid, revision: number): Promise<void> {
    const { content } = await w.head("Board", id);
    await w.seedRecord("Board", id, { ...content, title: `edited ${String(revision)}` }, revision);
  }

  const sent = (c: ReturnType<typeof newClient>) =>
    c.port.bodies.map((b) => JSON.parse(b) as OperationEnvelope);

  it("INK_board_edit_does_not_strand_offline_ink", async () => {
    const board = await w.seedBoard();
    const c = newClient(w, board);
    const s = newStroke();
    const drawn = await draw(c, s, 3, "completed");
    await editBoard(board, 2);

    const [outcome] = await c.engine.syncAll();
    expect(outcome).toMatchObject({ status: "synced", retry: false });
    // Current envelopes never carry a Board precondition, so nothing is re-derived either.
    for (const e of sent(c)) expect(e.targets.map((t) => t.kind)).toEqual(["Stroke"]);
    expect(c.port.bodies).toHaveLength(4);
    const server = await c.port.chunks(s.stroke_id, 0, 3);
    expect(server.map((x) => x.points)).toEqual(drawn.map((x) => x.points));
    expect((await w.head("Stroke", s.stroke_id as Uuid)).content["end_state"]).toBe("completed");
  });

  it("INK_board_existence_is_still_checked_for_unbound_envelopes", async () => {
    const c = newClient(w, newId());
    const s = newStroke();
    await draw(c, s, 1);
    const receipt = await w.call(
      JSON.parse(at(await c.journal.pendingOutbox(s.stroke_id), 0).envelope_json ?? "null"),
    );
    expect(receipt).toMatchObject({ outcome: "REJECTED", reason_code: "REFERENCE_MISSING" });
  });

  it("INK_queued_board_bound_envelope_is_rederived_under_a_new_key", async () => {
    const board = await w.seedBoard();
    const old = newClient(w, board, undefined, legacyBoardBuilder(w, board, 1));
    const s = newStroke();
    const drawn = await draw(old, s, 2, "completed");
    const [queued] = await old.journal.outbox(s.stroke_id);
    const oldBytes = queued?.envelope_json;
    await editBoard(board, 2);
    // The app upgrades: same durable journal, current envelope builder.
    const c = restart(w, board, old);

    const [outcome] = await c.engine.syncAll();
    expect(outcome).toMatchObject({ status: "synced", retry: false });
    expect((await c.journal.syncRecord(s.stroke_id))?.quarantine).toBeNull();

    // The stale answer is recorded under the old key and stays there; the retry has a new key.
    const first = at(sent(c), 0);
    expect(first.targets.map((t) => t.kind)).toEqual(["Stroke", "Board"]);
    expect(JSON.stringify(first)).toBe(oldBytes);
    const oldKey = first.idempotency_key;
    const recorded = await w.owner.query<{ outcome: string }>(
      `SELECT outcome FROM operations WHERE workspace_id = $1 AND idempotency_key = $2`,
      [w.workspace, oldKey],
    );
    expect(recorded.rows.map((r) => r.outcome)).toEqual(["CONFLICTED"]);
    const second = at(sent(c), 1);
    expect(second.idempotency_key).toBe(`${oldKey}:g1`);
    expect(second.targets.map((t) => t.kind)).toEqual(["Stroke"]);
    expect(second.payload).toEqual(first.payload);
    const entry = at(await c.journal.outbox(s.stroke_id), 0);
    expect(entry).toMatchObject({ generation: 1, superseded_keys: [oldKey], state: "confirmed" });

    // Local ink is untouched and the server holds exactly the original points.
    const local = await c.journal.chunks(s.stroke_id);
    expect(local.map((x) => x.points)).toEqual(drawn.map((x) => x.points));
    const server = await c.port.chunks(s.stroke_id, 0, 2);
    expect(server.map((x) => x.points)).toEqual(drawn.map((x) => x.points));
    expect((await w.head("Stroke", s.stroke_id as Uuid)).content["end_state"]).toBe("completed");
  });

  it("INK_stale_board_alone_is_not_divergence_but_real_divergence_still_quarantines", async () => {
    const board = await w.seedBoard();
    const a = newClient(w, board);
    const oldB = newClient(w, board, undefined, legacyBoardBuilder(w, board, 1));
    const s = newStroke();
    // Two devices cut different chunks for index 0 of the same stroke.
    await draw(a, s, 1);
    await draw(oldB, s, 1);
    await a.engine.syncAll();
    await editBoard(board, 2);
    const b = restart(w, board, oldB);
    const [outcome] = await b.engine.syncAll();
    expect(outcome).toMatchObject({ status: "quarantined" });
    expect((await b.journal.syncRecord(s.stroke_id))?.quarantine?.reason).toBe("chunk_diverged");
    // Quarantine kept the local chunk exactly as drawn and queued nothing new.
    expect(at(await b.journal.outbox(s.stroke_id), 0).generation).toBeUndefined();
  });

  it("INK_long_board_bound_queue_is_not_quarantined_for_its_length", async () => {
    const board = await w.seedBoard();
    const old = newClient(w, board, undefined, legacyBoardBuilder(w, board, 1));
    const s = newStroke();
    // More queued chunks than the engine has passes: re-deriving each one is progress.
    const drawn = await draw(old, s, 12, "completed");
    await editBoard(board, 2);
    const c = restart(w, board, old);

    const [outcome] = await c.engine.syncAll();
    expect(outcome).toMatchObject({ status: "synced", retry: false });
    expect((await c.journal.syncRecord(s.stroke_id))?.quarantine).toBeNull();
    const server = await c.port.chunks(s.stroke_id, 0, 12);
    expect(server.map((x) => x.points)).toEqual(drawn.map((x) => x.points));
  });

  it("INK_queued_board_bound_seal_is_rebuilt_without_the_board_precondition", async () => {
    const board = await w.seedBoard();
    const old = newClient(w, board, undefined, legacyBoardBuilder(w, board, 1));
    const s = newStroke();
    await draw(old, s, 1, "completed");
    for (const e of await old.journal.pendingOutbox(s.stroke_id)) {
      await w.ok(JSON.parse(e.envelope_json ?? "null"));
    }
    await old.journal.confirmThrough(s.stroke_id, 1);
    const stale = await old.journal.buildSeal(s.stroke_id, 2);
    await editBoard(board, 2);
    const c = restart(w, board, old);
    expect((JSON.parse(stale.envelope_json ?? "null") as OperationEnvelope).targets).toHaveLength(
      2,
    );

    const outcome = await c.engine.syncStroke(s.stroke_id);
    expect(outcome).toMatchObject({ status: "synced" });
    const seals = sent(c).filter((e) => e.name === "SealStroke");
    expect(seals.map((e) => e.targets.map((t) => t.kind))).toEqual([
      ["Stroke", "Board"],
      ["Stroke"],
    ]);
    expect(at(seals, 1).idempotency_key).not.toBe(stale.idempotency_key);
  });
});
