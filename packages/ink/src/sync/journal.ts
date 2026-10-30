import { newId, type OperationEnvelope, type Uuid } from "@cboard/contracts";
import {
  planAppend,
  planSeal,
  sealed,
  TerminalConflictError,
  type ChunkStore,
  type NewStroke,
} from "../store.js";
import type { StoredChunk, StoredStroke, StrokeHead, TerminalState } from "../types.js";
import { STORE_NAMES, type JournalBackend, type JournalTx } from "./backend.js";
import {
  AdoptionError,
  InvariantError,
  countViolations,
  summarizeLatency,
  type EnvelopeBuilder,
  type LatencySummary,
  type OutboxEntry,
  type QuarantineRecord,
  type SealRecord,
  type StrokeCounts,
  type SyncRecord,
} from "./types.js";

export interface JournalScope {
  boardId: string;
  frameId: string | null;
}

export interface JournalOptions {
  scope: JournalScope;
  builder: EnvelopeBuilder;
  clock?: () => number;
}

const asUuid = (value: string): Uuid => value as Uuid;

/**
 * True when a stored envelope still carries a Board precondition. Envelopes are cut without one
 * now (a Board edit says nothing about the ink, INV-2); older ones queued before that change
 * may still have it, and the server can answer them with a terminal stale-precondition receipt.
 */
export function isBoardBound(envelopeJson: string | null): boolean {
  if (envelopeJson === null) return false;
  const envelope = JSON.parse(envelopeJson) as Pick<OperationEnvelope, "targets">;
  return envelope.targets.some((t) => t.kind === "Board");
}

/** A Board-bound append is re-derived at most this many times; the replacement has no Board target. */
export const MAX_BOARD_REISSUES = 1;

/** What the caller saw when it decided to re-derive; the write only applies if it still holds. */
export interface ReissueExpectation {
  idempotency_key: string | null;
  generation: number;
}

export const QUARANTINE_FORMAT = "cboard.ink.quarantine.v1";

/** Everything needed to recover a diverged stroke by hand. Original points are copied verbatim. */
export interface QuarantineBundle {
  format: typeof QUARANTINE_FORMAT;
  stroke_id: string;
  head: StrokeHead;
  chunks: StoredChunk[];
  outbox: OutboxEntry[];
  seal: SealRecord | null;
  sync: SyncRecord;
}

const sum = (rows: readonly { points: readonly unknown[] }[]): number =>
  rows.reduce((n, r) => n + r.points.length, 0);

const pointsOf = (rows: readonly StoredChunk[]) => rows.flatMap((c) => c.points);

/**
 * Durable ink and sync state in one transactional store. A chunk, its immutable retry envelope,
 * the stroke head, the sync record and (when the stroke ends) the seal intent are written in ONE
 * transaction, so a crash leaves either all of them or none. It is the `ChunkStore` the recorder
 * writes to; nothing here rewrites stored points (INV-2).
 */
export class InkJournal implements ChunkStore {
  private readonly clock: () => number;
  private readonly captured = new Map<string, number>();
  private readonly persistSamples: number[] = [];

  constructor(
    private readonly backend: JournalBackend,
    private readonly options: JournalOptions,
  ) {
    this.clock = options.clock ?? (() => performance.now());
  }

  /** Local persistence latency (journal transaction only), never including the network. */
  get persistLatencyMs(): readonly number[] {
    return this.persistSamples;
  }

  persistLatency(): LatencySummary {
    return summarizeLatency(this.persistSamples);
  }

  /** Wire to `RecorderEvents.captured`. */
  noteCaptured(strokeId: string, accepted: number): void {
    this.captured.set(strokeId, (this.captured.get(strokeId) ?? 0) + accepted);
  }

  // --- ChunkStore ---

  async append(
    stroke: NewStroke,
    chunk: StoredChunk,
    terminal: TerminalState | null,
  ): Promise<void> {
    const started = this.clock();
    await this.backend.run(STORE_NAMES, "rw", async (tx) => {
      const id = stroke.stroke_id;
      const head = await tx.get<StrokeHead>("heads", id);
      const existing = await tx.get<StoredChunk>("chunks", [id, chunk.index]);
      const earlier = terminal === null ? [] : await tx.byStroke<StoredChunk>("chunks", id);
      const plan = planAppend(head, existing, stroke, chunk, terminal, () =>
        pointsOf([...earlier, ...(existing ? [] : [chunk])]),
      );
      if (plan.writeChunk) {
        await tx.add("chunks", chunk);
        await tx.add("outbox", this.outboxEntry(stroke, chunk));
        if ((await tx.get<SyncRecord>("sync", id)) === undefined) {
          await tx.add("sync", this.freshSync(id));
        }
      }
      if (plan.head) await tx.put("heads", plan.head);
      if (plan.head && plan.head.end_state !== "open") {
        await this.writeSealIntent(tx, plan.head.stroke_id, plan.head, chunk.digest);
      }
    });
    this.persistSamples.push(this.clock() - started);
  }

  async seal(strokeId: string, terminal: TerminalState): Promise<void> {
    const started = this.clock();
    await this.backend.run(STORE_NAMES, "rw", async (tx) => {
      const head = await tx.get<StrokeHead>("heads", strokeId);
      const chunks = await tx.byStroke<StoredChunk>("chunks", strokeId);
      const next = planSeal(head, strokeId, terminal, () => pointsOf(chunks));
      if (!next) return;
      await tx.put("heads", next);
      const last = chunks[chunks.length - 1];
      if (!last) throw new Error(`stroke ${strokeId} has a head but no chunks`);
      await this.writeSealIntent(tx, strokeId, next, last.digest);
    });
    this.persistSamples.push(this.clock() - started);
  }

  async recover(exclude: ReadonlySet<string> = new Set()): Promise<string[]> {
    const heads = await this.backend.run(["heads"], "r", (tx) => tx.all<StrokeHead>("heads"));
    const done: string[] = [];
    for (const h of heads) {
      if (h.end_state !== "open" || exclude.has(h.stroke_id)) continue;
      try {
        await this.seal(h.stroke_id, "interrupted");
        done.push(h.stroke_id);
      } catch (error) {
        if (!(error instanceof TerminalConflictError)) throw error;
      }
    }
    return done;
  }

  async strokes(): Promise<StoredStroke[]> {
    return this.backend.run(["heads", "chunks"], "r", async (tx) => {
      const out: StoredStroke[] = [];
      for (const head of await tx.all<StrokeHead>("heads")) {
        out.push({
          head,
          points: pointsOf(await tx.byStroke<StoredChunk>("chunks", head.stroke_id)),
        });
      }
      return out;
    });
  }

  async stroke(strokeId: string): Promise<StoredStroke | null> {
    return this.backend.run(["heads", "chunks"], "r", async (tx) => {
      const head = await tx.get<StrokeHead>("heads", strokeId);
      if (!head) return null;
      return { head, points: pointsOf(await tx.byStroke<StoredChunk>("chunks", strokeId)) };
    });
  }

  chunks(strokeId: string): Promise<StoredChunk[]> {
    return this.backend.run(["chunks"], "r", (tx) => tx.byStroke<StoredChunk>("chunks", strokeId));
  }

  // --- sync state ---

  syncRecord(strokeId: string): Promise<SyncRecord | undefined> {
    return this.backend.run(["sync"], "r", (tx) => tx.get<SyncRecord>("sync", strokeId));
  }

  syncRecords(): Promise<SyncRecord[]> {
    return this.backend.run(["sync"], "r", (tx) => tx.all<SyncRecord>("sync"));
  }

  outbox(strokeId: string): Promise<OutboxEntry[]> {
    return this.backend.run(["outbox"], "r", (tx) => tx.byStroke<OutboxEntry>("outbox", strokeId));
  }

  async pendingOutbox(strokeId: string): Promise<OutboxEntry[]> {
    return (await this.outbox(strokeId)).filter((e) => e.state === "pending");
  }

  sealRecord(strokeId: string): Promise<SealRecord | undefined> {
    return this.backend.run(["seals"], "r", (tx) => tx.get<SealRecord>("seals", strokeId));
  }

  /**
   * Acknowledges chunks [0, count). Monotone: a lower count is ignored, and a count past the
   * durable chunks is an invariant violation (the server cannot have more than was written).
   */
  async confirmThrough(strokeId: string, count: number): Promise<void> {
    await this.backend.run(["heads", "outbox", "sync"], "rw", async (tx) => {
      const head = await tx.get<StrokeHead>("heads", strokeId);
      const sync = await tx.get<SyncRecord>("sync", strokeId);
      if (!head || !sync) throw new InvariantError(`unknown stroke ${strokeId}`);
      if (count > head.chunk_count) {
        throw new InvariantError(
          `confirmed ${String(count)} exceeds durable ${String(head.chunk_count)}`,
        );
      }
      if (count <= sync.confirmed_chunks) return;
      const outbox = await tx.byStroke<OutboxEntry>("outbox", strokeId);
      let points = 0;
      for (const e of outbox) {
        if (e.index < count) {
          points += e.point_count;
          if (e.state !== "confirmed") await tx.put("outbox", { ...e, state: "confirmed" });
        }
      }
      await tx.put("sync", { ...sync, confirmed_chunks: count, confirmed_points: points });
    });
  }

  /**
   * Builds the SealStroke envelope from the stored intent and the server's current revision,
   * and stores it so every retry sends the same bytes. An already built envelope is returned.
   */
  async buildSeal(strokeId: string, serverRevision: number): Promise<SealRecord> {
    return this.backend.run(["seals"], "rw", async (tx) => {
      const seal = await tx.get<SealRecord>("seals", strokeId);
      if (!seal || seal.state === "confirmed")
        throw new Error(`no open seal intent for ${strokeId}`);
      if (seal.envelope_json !== null) return seal;
      const operationId = newId();
      const key = `ink-seal:${strokeId}:${String(seal.generation)}`;
      const envelope = this.options.builder.build({
        operation_id: operationId,
        idempotency_key: key,
        name: "SealStroke",
        payload: {
          stroke_id: strokeId,
          board_id: seal.board_id,
          end_state: seal.end_state,
          expected_chunk_count: seal.expected_chunk_count,
          last_chunk_digest: seal.last_chunk_digest,
        },
        targets: [{ kind: "Stroke", id: asUuid(strokeId), expected_revision: serverRevision }],
      });
      const built: SealRecord = {
        ...seal,
        operation_id: operationId,
        idempotency_key: key,
        envelope_json: JSON.stringify(envelope),
        state: "built",
      };
      await tx.put("seals", built);
      return built;
    });
  }

  /**
   * Re-derives a pending append whose stored envelope still carries a Board precondition, under
   * a NEW idempotency key (`<old key>:g<generation>`). The original bytes are kept verbatim in
   * `original_envelope_json` and the superseded key in `superseded_keys`; the chunk id, index,
   * points and digest are copied into a fresh envelope without the Board target. Call it only
   * once the stored receipt proved the old operation did not apply and the server's chunks
   * matched ours.
   *
   * One transaction and a compare-and-set against `expected` (the key and generation the caller
   * observed): a second pass, tab or engine that lost the race finds the entry already replaced
   * and returns false instead of stacking another generation. Replacements are capped at
   * `MAX_BOARD_REISSUES`.
   */
  async reissueBoardBoundAppend(
    strokeId: string,
    index: number,
    expected?: ReissueExpectation,
  ): Promise<boolean> {
    return this.backend.run(["outbox"], "rw", async (tx) => {
      const entry = await tx.get<OutboxEntry>("outbox", [strokeId, index]);
      if (
        !entry ||
        entry.origin !== "local" ||
        entry.state !== "pending" ||
        entry.envelope_json === null ||
        !isBoardBound(entry.envelope_json)
      ) {
        return false;
      }
      if (
        expected !== undefined &&
        (entry.idempotency_key !== expected.idempotency_key ||
          (entry.generation ?? 0) !== expected.generation)
      ) {
        return false;
      }
      if ((entry.generation ?? 0) >= MAX_BOARD_REISSUES) return false;
      const old = JSON.parse(entry.envelope_json) as OperationEnvelope<{
        chunk: { id: string; index: number; digest: string };
      }>;
      const { chunk } = old.payload;
      if (chunk.id !== entry.chunk_id || chunk.index !== index || chunk.digest !== entry.digest) {
        throw new InvariantError(
          `stored envelope for chunk ${String(index)} differs from its entry`,
        );
      }
      const generation = (entry.generation ?? 0) + 1;
      const operationId = newId();
      const key = `${old.idempotency_key}:g${String(generation)}`;
      const envelope = this.options.builder.build({
        operation_id: operationId,
        idempotency_key: key,
        name: "AppendStrokeChunk",
        payload: old.payload,
        targets: old.targets.filter((t) => t.kind !== "Board"),
      });
      await tx.put("outbox", {
        ...entry,
        generation,
        superseded_keys: [...(entry.superseded_keys ?? []), old.idempotency_key],
        original_envelope_json: entry.original_envelope_json ?? entry.envelope_json,
        operation_id: operationId,
        idempotency_key: key,
        envelope_json: JSON.stringify(envelope),
      } satisfies OutboxEntry);
      return true;
    });
  }

  /** Drops a built envelope whose revision went stale; the intent stays, the next build is fresh. */
  async discardSealEnvelope(strokeId: string): Promise<void> {
    await this.backend.run(["seals"], "rw", async (tx) => {
      const seal = await tx.get<SealRecord>("seals", strokeId);
      if (!seal || seal.state === "confirmed") return;
      await tx.put("seals", {
        ...seal,
        generation: seal.generation + 1,
        operation_id: null,
        idempotency_key: null,
        envelope_json: null,
        state: "intent",
      });
    });
  }

  async confirmSeal(strokeId: string): Promise<void> {
    await this.backend.run(["seals"], "rw", async (tx) => {
      const seal = await tx.get<SealRecord>("seals", strokeId);
      if (seal) await tx.put("seals", { ...seal, state: "confirmed" });
    });
  }

  /**
   * Adopts chunks the server holds and this device lacks, all or nothing: every chunk must
   * continue the local sequence exactly, or no chunk is written. A server terminal state seals
   * the local head too. Digests are verified by the caller before this transaction (the
   * transaction cannot await a hash); contiguity and head state are re-checked here.
   */
  async adopt(
    strokeId: string,
    adopted: readonly StoredChunk[],
    serverTerminal: TerminalState | null,
  ): Promise<void> {
    await this.backend.run(STORE_NAMES, "rw", async (tx) => {
      const head = await tx.get<StrokeHead>("heads", strokeId);
      const sync = await tx.get<SyncRecord>("sync", strokeId);
      if (!head || !sync) throw new AdoptionError(`unknown stroke ${strokeId}`);
      if (head.end_state !== "open") throw new AdoptionError("local stroke is already sealed");
      adopted.forEach((c, i) => {
        if (c.stroke_id !== strokeId || c.index !== head.chunk_count + i) {
          throw new AdoptionError(`chunk ${String(c.index)} does not continue the local sequence`);
        }
      });
      const local = await tx.byStroke<StoredChunk>("chunks", strokeId);
      for (const c of adopted) {
        await tx.add("chunks", c);
        await tx.add("outbox", {
          stroke_id: strokeId,
          index: c.index,
          chunk_id: c.id,
          digest: c.digest,
          point_count: c.points.length,
          operation_id: null,
          idempotency_key: null,
          envelope_json: null,
          origin: "server",
          state: "confirmed",
          durable_at: this.clock(),
        } satisfies OutboxEntry);
      }
      const all = [...local, ...adopted];
      const grown: StrokeHead = { ...head, chunk_count: head.chunk_count + adopted.length };
      await tx.put(
        "heads",
        sealed(grown, serverTerminal, () => pointsOf(all)),
      );
      await tx.put("sync", {
        ...sync,
        confirmed_chunks: grown.chunk_count,
        confirmed_points: sum(all),
        server_end_state: serverTerminal ?? sync.server_end_state,
      });
    });
  }

  /** Stops syncing this stroke. Local ink, outbox and seal stay exactly as they are (INV-2). */
  async quarantine(strokeId: string, record: QuarantineRecord): Promise<void> {
    await this.backend.run(["sync"], "rw", async (tx) => {
      const sync = await tx.get<SyncRecord>("sync", strokeId);
      if (!sync) throw new Error(`unknown stroke ${strokeId}`);
      if (sync.status === "quarantined") return;
      await tx.put("sync", {
        ...sync,
        status: "quarantined",
        quarantine: record,
        server_end_state: record.server === null ? sync.server_end_state : record.server.end_state,
      });
    });
  }

  async exportQuarantine(strokeId: string): Promise<QuarantineBundle> {
    return this.backend.run(STORE_NAMES, "r", async (tx) => {
      const head = await tx.get<StrokeHead>("heads", strokeId);
      const sync = await tx.get<SyncRecord>("sync", strokeId);
      if (!head || !sync) throw new Error(`unknown stroke ${strokeId}`);
      return {
        format: QUARANTINE_FORMAT,
        stroke_id: strokeId,
        head,
        chunks: await tx.byStroke<StoredChunk>("chunks", strokeId),
        outbox: await tx.byStroke<OutboxEntry>("outbox", strokeId),
        seal: (await tx.get<SealRecord>("seals", strokeId)) ?? null,
        sync,
      };
    });
  }

  async counts(strokeId: string): Promise<StrokeCounts> {
    const counts = await this.backend.run(["heads", "chunks", "sync"], "r", async (tx) => {
      const sync = await tx.get<SyncRecord>("sync", strokeId);
      const chunks = await tx.byStroke<StoredChunk>("chunks", strokeId);
      return {
        captured_points: this.captured.get(strokeId) ?? null,
        durable_chunks: chunks.length,
        durable_points: sum(chunks),
        confirmed_chunks: sync?.confirmed_chunks ?? 0,
        confirmed_points: sync?.confirmed_points ?? 0,
      } satisfies StrokeCounts;
    });
    return counts;
  }

  /** Throws InvariantError if confirmed <= durable <= captured does not hold. */
  async assertInvariants(strokeId: string): Promise<StrokeCounts> {
    const counts = await this.counts(strokeId);
    const violations = countViolations(counts);
    if (violations.length > 0) throw new InvariantError(violations.join("; "));
    return counts;
  }

  // --- internals ---

  private freshSync(strokeId: string): SyncRecord {
    return {
      stroke_id: strokeId,
      board_id: this.options.scope.boardId,
      frame_id: this.options.scope.frameId,
      confirmed_chunks: 0,
      confirmed_points: 0,
      status: "active",
      quarantine: null,
      server_end_state: null,
    };
  }

  /** The envelope is fixed here, inside the persisting transaction, and never rebuilt. */
  private outboxEntry(stroke: NewStroke, chunk: StoredChunk): OutboxEntry {
    const { boardId, frameId } = this.options.scope;
    const operationId = newId();
    const key = `ink-append:${stroke.stroke_id}:${String(chunk.index)}`;
    const envelope = this.options.builder.build({
      operation_id: operationId,
      idempotency_key: key,
      name: "AppendStrokeChunk",
      payload: {
        stroke_id: stroke.stroke_id,
        board_id: boardId,
        ...(frameId === null ? {} : { frame_id: frameId }),
        pointer_type: stroke.pointer_type,
        coordinate_space: stroke.coordinate_space,
        chunk: { id: chunk.id, index: chunk.index, points: chunk.points, digest: chunk.digest },
      },
      targets: [
        {
          kind: "Stroke",
          id: asUuid(stroke.stroke_id),
          expected_revision: chunk.index === 0 ? null : chunk.index,
        },
      ],
    });
    return {
      stroke_id: stroke.stroke_id,
      index: chunk.index,
      chunk_id: chunk.id,
      digest: chunk.digest,
      point_count: chunk.points.length,
      operation_id: operationId,
      idempotency_key: key,
      envelope_json: JSON.stringify(envelope),
      origin: "local",
      state: "pending",
      durable_at: this.clock(),
    };
  }

  private async writeSealIntent(
    tx: JournalTx,
    strokeId: string,
    head: StrokeHead,
    lastDigest: string,
  ): Promise<void> {
    if (head.end_state === "open") return;
    if ((await tx.get<SealRecord>("seals", strokeId)) !== undefined) return;
    await tx.put("seals", {
      stroke_id: strokeId,
      board_id: this.options.scope.boardId,
      end_state: head.end_state,
      expected_chunk_count: head.chunk_count,
      last_chunk_digest: lastDigest,
      generation: 0,
      operation_id: null,
      idempotency_key: null,
      envelope_json: null,
      state: "intent",
    } satisfies SealRecord);
  }
}
