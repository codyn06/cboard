import { newId, type Receipt, type Uuid } from "@cboard/contracts";
import {
  InkJournal,
  MemoryBackend,
  StrokeSyncEngine,
  chunkDigest as browserDigest,
  type EnvelopeBuilder,
  type InkPoint,
  type InkServerPort,
  type JournalBackend,
  type NewStroke,
  type ServerChunk,
  type ServerStrokeView,
  type StoredChunk,
  type TerminalState,
} from "@cboard/ink";
import type { World } from "./harness.js";

/** The real OperationService behind the client port, with fault injection at the network edge. */
export class WorldPort implements InkServerPort {
  /** Every body that reached `submit`, in order, for byte-identity assertions. */
  readonly bodies: string[] = [];
  /** Next n submits reach the server, then throw: the ack is lost. */
  dropAcks = 0;
  /** Next n submits throw before reaching the server. */
  failBefore = 0;
  /** Next fetched chunks are altered by this function (verification must reject them). */
  tamperChunks: ((chunks: ServerChunk[]) => ServerChunk[]) | null = null;

  constructor(private readonly w: World) {}

  async submit(body: string): Promise<Receipt> {
    this.bodies.push(body);
    if (this.failBefore > 0) {
      this.failBefore--;
      throw new Error("network down");
    }
    const receipt = await this.w.call(JSON.parse(body));
    if (this.dropAcks > 0) {
      this.dropAcks--;
      throw new Error("ack lost");
    }
    return receipt;
  }

  async stroke(strokeId: string): Promise<ServerStrokeView | null> {
    let head;
    try {
      head = await this.w.head("Stroke", strokeId as Uuid);
    } catch {
      return null;
    }
    const rows = await this.rows(strokeId);
    const c = head.content;
    return {
      revision: head.revision,
      board_id: c["board_id"] as string,
      pointer_type: c["pointer_type"] as "pen" | "touch" | "mouse",
      coordinate_space: c["coordinate_space"] as string,
      end_state: c["end_state"] as "open" | "completed" | "interrupted" | "abandoned",
      chunks: rows.map((r) => ({ id: r.id, index: r.idx, digest: r.digest })),
    };
  }

  async chunks(strokeId: string, from: number, to: number): Promise<ServerChunk[]> {
    const out = (await this.rows(strokeId))
      .filter((r) => r.idx >= from && r.idx < to)
      .map((r) => ({
        id: r.id,
        index: r.idx,
        digest: r.digest,
        points: JSON.parse(r.points) as InkPoint[],
      }));
    return this.tamperChunks ? this.tamperChunks(out) : out;
  }

  private async rows(strokeId: string) {
    return (
      await this.w.owner.query<{ idx: number; id: string; points: string; digest: string }>(
        `SELECT idx, id, points::text AS points, digest FROM stroke_chunks WHERE stroke_id = $1 ORDER BY idx`,
        [strokeId],
      )
    ).rows;
  }
}

/** Fills identity from the World; ids, keys and targets come from the journal unchanged. */
export function worldBuilder(w: World): EnvelopeBuilder {
  return {
    build(draft) {
      const envelope = w.envelope(draft.name, draft.payload, {
        key: draft.idempotency_key,
        targets: draft.targets,
      });
      return { ...envelope, operation_id: draft.operation_id };
    },
  };
}

/**
 * Builds envelopes the way a pre-change client did: with a Board precondition fixed at cut time.
 * Used to queue legacy envelopes; current journals never add one.
 */
export function legacyBoardBuilder(
  w: World,
  boardId: Uuid,
  boardRevision: number,
): EnvelopeBuilder {
  const base = worldBuilder(w);
  return {
    build: (draft) =>
      base.build({
        ...draft,
        targets: [
          ...draft.targets,
          { kind: "Board", id: boardId, expected_revision: boardRevision },
        ],
      }),
  };
}

export interface Client {
  backend: JournalBackend;
  journal: InkJournal;
  port: WorldPort;
  engine: StrokeSyncEngine;
}

/** A device: its own durable store, journal, engine and network edge. Reuse `backend` to restart. */
export function newClient(
  w: World,
  boardId: Uuid,
  backend: JournalBackend = new MemoryBackend(),
  builder: EnvelopeBuilder = worldBuilder(w),
): Client {
  const port = new WorldPort(w);
  const journal = new InkJournal(backend, { scope: { boardId, frameId: null }, builder });
  return { backend, journal, port, engine: new StrokeSyncEngine(journal, port) };
}

/** Restarts a device: same durable backend, fresh journal/engine memory, optionally a new port. */
export function restart(w: World, boardId: Uuid, client: Client): Client {
  return newClient(w, boardId, client.backend);
}

export function points(count: number, startT = 0): InkPoint[] {
  return Array.from({ length: count }, (_, i) => ({
    x: i * 1.5,
    y: Math.sin(i + startT) * 10,
    t: startT + i * 8,
    pressure: i % 2 === 0 ? 0.4 : 0.6,
  }));
}

export async function makeChunk(
  strokeId: string,
  index: number,
  pts: InkPoint[] = points(4, index * 100),
  id: string = newId(),
): Promise<StoredChunk> {
  return { stroke_id: strokeId, index, id, points: pts, digest: await browserDigest(pts) };
}

export const newStroke = (strokeId: string = newId()): NewStroke => ({
  stroke_id: strokeId,
  pointer_type: "pen",
  coordinate_space: "board",
});

/** Persists `count` chunks locally (nothing is sent); the last one carries `terminal` if given. */
export async function draw(
  client: Client,
  stroke: NewStroke,
  count: number,
  terminal: TerminalState | null = null,
  from = 0,
): Promise<StoredChunk[]> {
  const out: StoredChunk[] = [];
  for (let i = from; i < from + count; i++) {
    const chunk = await makeChunk(stroke.stroke_id, i);
    await client.journal.append(stroke, chunk, i === from + count - 1 ? terminal : null);
    out.push(chunk);
  }
  return out;
}

export async function serverChunkRows(w: World, strokeId: string) {
  return (
    await w.owner.query<{ idx: number; id: string; digest: string }>(
      `SELECT idx, id, digest FROM stroke_chunks WHERE stroke_id = $1 ORDER BY idx`,
      [strokeId],
    )
  ).rows;
}

export function at<T>(items: readonly T[], index: number): T {
  const item = items[index];
  if (item === undefined) throw new Error(`no item at ${String(index)}`);
  return item;
}
