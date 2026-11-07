import type { RecordKind, Uuid } from "@cboard/contracts";
import { fromRow, specOf, type Db } from "@cboard/postgres";

/** Public read slugs -> record kind and the only columns a client may filter on. */
interface ReadSpec {
  kind: RecordKind;
  filters: readonly string[];
  /** Large bodies are omitted from list responses and returned by id. */
  omitFromList?: readonly string[];
}

export const READ_SPECS = {
  sources: { kind: "Source", filters: [] },
  snapshots: {
    kind: "SourceSnapshot",
    filters: ["source_id"],
    omitFromList: ["content"],
  },
  excerpts: { kind: "Excerpt", filters: ["snapshot_id"] },
  claims: { kind: "Claim", filters: [] },
  "claim-revisions": { kind: "ClaimRevision", filters: ["claim_id"] },
  relationships: { kind: "EvidenceRelationship", filters: ["claim_id"] },
  reviews: { kind: "Review", filters: ["target_relationship_id"] },
  boards: { kind: "Board", filters: [] },
  frames: { kind: "Frame", filters: ["board_id"] },
  cards: { kind: "Card", filters: ["board_id"] },
  strokes: { kind: "Stroke", filters: ["board_id"] },
} as const satisfies Record<string, ReadSpec>;

export type ReadSlug = keyof typeof READ_SPECS;

export function isReadSlug(value: string): value is ReadSlug {
  return Object.hasOwn(READ_SPECS, value);
}

export interface ReadRecord {
  kind: RecordKind;
  id: Uuid;
  revision: number;
  content: Record<string, unknown>;
  created_by: unknown;
  created_operation_id: Uuid;
}

export const DEFAULT_PAGE = 100;
export const MAX_PAGE = 500;

function select(kind: RecordKind): { from: string } {
  const spec = specOf(kind);
  if (spec.heads) {
    return {
      from: `${spec.heads} h JOIN ${spec.table} r
             ON r.workspace_id = h.workspace_id AND r.id = h.id AND r.revision = h.revision`,
    };
  }
  return { from: `${spec.table} r` };
}

function toRecord(kind: RecordKind, row: Record<string, unknown>): ReadRecord {
  const spec = specOf(kind);
  return {
    kind,
    id: row["id"] as Uuid,
    revision: spec.heads ? (row["revision"] as number) : 1,
    content: fromRow(spec, row),
    created_by: row["created_by"],
    created_operation_id: row["created_operation_id"] as Uuid,
  };
}

/** Every query is bound to one workspace id taken from a membership-checked path. */
export interface Queryable {
  query(sql: string, params?: unknown[]): Promise<{ rows: unknown[]; rowCount: number | null }>;
}

export class Reads {
  constructor(
    private readonly db: Db,
    private readonly q: Queryable = db.pool,
  ) {}

  /** Runs reads against one consistent snapshot (repeatable read, read only). */
  async snapshot<T>(fn: (reads: Reads) => Promise<T>): Promise<T> {
    const client = await this.db.pool.connect();
    let discard = false;
    try {
      await client.query("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY");
      const result = await fn(new Reads(this.db, client));
      await client.query("COMMIT");
      return result;
    } catch (error) {
      // A failed ROLLBACK leaves the session mid-transaction: destroy it, never pool it.
      discard = await client.query("ROLLBACK").then(
        () => false,
        () => true,
      );
      throw error;
    } finally {
      client.release(discard);
    }
  }

  async get(workspace: Uuid, slug: ReadSlug, id: Uuid): Promise<ReadRecord | null> {
    const { kind } = READ_SPECS[slug];
    const { from } = select(kind);
    const result = await this.q.query(
      `SELECT r.* FROM ${from} WHERE r.workspace_id = $1 AND r.id = $2`,
      [workspace, id],
    );
    const row = result.rows[0] as Record<string, unknown> | undefined;
    return row ? toRecord(kind, row) : null;
  }

  async list(
    workspace: Uuid,
    slug: ReadSlug,
    options: { filters: Partial<Record<string, Uuid>>; after: Uuid | null; limit: number },
  ): Promise<{ records: ReadRecord[]; next: Uuid | null }> {
    const spec: ReadSpec = READ_SPECS[slug];
    const { from } = select(spec.kind);
    const params: unknown[] = [workspace];
    const where = ["r.workspace_id = $1"];
    for (const column of spec.filters) {
      const value = options.filters[column];
      if (value === undefined) continue;
      params.push(value);
      where.push(`r.${column} = $${String(params.length)}`);
    }
    if (options.after) {
      params.push(options.after);
      where.push(`r.id > $${String(params.length)}`);
    }
    params.push(options.limit + 1);
    const result = await this.q.query(
      `SELECT r.* FROM ${from} WHERE ${where.join(" AND ")}
       ORDER BY r.id LIMIT $${String(params.length)}`,
      params,
    );
    const rows = result.rows as Record<string, unknown>[];
    const page = rows.slice(0, options.limit).map((row) => {
      const record = toRecord(spec.kind, row);
      for (const key of spec.omitFromList ?? []) Reflect.deleteProperty(record.content, key);
      return record;
    });
    const next = rows.length > options.limit ? (page[page.length - 1]?.id ?? null) : null;
    return { records: page, next };
  }

  /** A board with its current frames, cards and strokes, from one snapshot. */
  boardContents(workspace: Uuid, boardId: Uuid) {
    return this.snapshot(async (r) => {
      const board = await r.get(workspace, "boards", boardId);
      if (!board) return null;
      const all = { filters: { board_id: boardId }, after: null, limit: MAX_PAGE };
      const frames = await r.list(workspace, "frames", all);
      const cards = await r.list(workspace, "cards", all);
      const strokes = await r.list(workspace, "strokes", all);
      return {
        board,
        frames: frames.records,
        cards: cards.records,
        strokes: strokes.records,
        truncated: [frames.next, cards.next, strokes.next].some((n) => n !== null),
      };
    });
  }

  /**
   * Stroke chunks (INV-2) from one snapshot together with the stroke head revision.
   * With bodies, `points` is the stored JSON text spliced verbatim so the response
   * cannot alter original ink; without, only index, id and digest. Returns null when
   * the stroke is not in this workspace. Board, pointer type and coordinate space ride along.
   */
  strokeChunksJson(
    workspace: Uuid,
    strokeId: Uuid,
    options: { afterIdx: number; limit: number; bodies: boolean },
  ): Promise<string | null> {
    return this.snapshot(async (r) => {
      const stroke = await r.get(workspace, "strokes", strokeId);
      if (!stroke) return null;
      const result = await r.q.query(
        `SELECT idx, id, digest, points::text AS points FROM stroke_chunks
         WHERE workspace_id = $1 AND stroke_id = $2 AND idx > $3
         ORDER BY idx LIMIT $4`,
        [workspace, strokeId, options.afterIdx, options.limit + 1],
      );
      const rows = result.rows as { idx: number; id: string; digest: string; points: string }[];
      const page = rows.slice(0, options.limit);
      const chunks = page.map(
        (row) =>
          `{"idx":${String(row.idx)},"id":${JSON.stringify(row.id)},"digest":${JSON.stringify(row.digest)}${options.bodies ? `,"points":${row.points}` : ""}}`,
      );
      const next = rows.length > options.limit ? (page[page.length - 1]?.idx ?? null) : null;
      // Stroke metadata is fixed by the first chunk; a syncing client compares it before trusting
      // any chunk (a mismatch quarantines the stroke instead of rewriting local ink, INV-2).
      const meta = ["board_id", "pointer_type", "coordinate_space"]
        .map((key) => `${JSON.stringify(key)}:${JSON.stringify(stroke.content[key] ?? null)}`)
        .join(",");
      return `{"stroke_id":${JSON.stringify(strokeId)},"revision":${String(stroke.revision)},"end_state":${JSON.stringify(stroke.content["end_state"] ?? null)},${meta},"chunks":[${chunks.join(",")}],"next_after_idx":${next === null ? "null" : String(next)}}`;
    });
  }
}
