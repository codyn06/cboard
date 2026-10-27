import type { CommitEffect, Principal, RecordKind, Uuid } from "@cboard/contracts";
import pg from "pg";

export type Isolation = "READ COMMITTED" | "SERIALIZABLE";

/** D4: retry the whole transaction on SQLSTATE 40001 at most three attempts. */
const MAX_ATTEMPTS = 3;
const SERIALIZATION_FAILURE = "40001";
export const UNIQUE_VIOLATION = "23505";

export class SerializationRetryExhausted extends Error {
  constructor() {
    super("serialization retries exhausted");
    this.name = "SerializationRetryExhausted";
  }
}

export function pgCode(error: unknown): string | undefined {
  if (typeof error === "object" && error !== null && "code" in error) {
    return typeof error.code === "string" ? error.code : undefined;
  }
  return undefined;
}

export interface RecordRow {
  workspace_id: Uuid;
  kind: RecordKind;
  id: Uuid;
  revision: number;
  content: Record<string, unknown>;
  created_by: Principal;
  created_operation_id: Uuid;
}

export interface OperationRow {
  operation_id: Uuid;
  workspace_id: Uuid;
  actor_id: Uuid;
  idempotency_key: string | null;
  request_digest: string | null;
  name: string;
  outcome: "ACCEPTED" | "REJECTED" | "CONFLICTED";
  receipt: Record<string, unknown>;
  commit_id: Uuid | null;
  parent_operation_id: Uuid | null;
  envelope: unknown;
}

export interface CommitInput {
  id: Uuid;
  workspace_id: Uuid;
  operation_ids: Uuid[];
  actor: unknown;
  on_behalf_of: Uuid;
  job_id: Uuid | null;
  authority_ref: unknown;
  effect: CommitEffect;
}

export interface OutboxInput {
  event_id: Uuid;
  workspace_id: Uuid;
  commit_id: Uuid;
  commit_sequence: string;
  operation_ids: Uuid[];
  effect: CommitEffect;
  payload: unknown;
}

export interface StrokeChunkInput {
  workspace_id: Uuid;
  stroke_id: Uuid;
  idx: number;
  id: Uuid;
  points: unknown;
  digest: string;
  created_operation_id: Uuid;
}

export class Tx {
  constructor(private readonly client: pg.PoolClient) {}

  private async rows<T extends object>(sql: string, params: unknown[] = []): Promise<T[]> {
    const result = await this.client.query<T>(sql, params);
    return result.rows;
  }

  async isMember(workspace: Uuid, principal: Uuid, kind: "human" | "agent"): Promise<boolean> {
    const rows = await this.rows(
      `SELECT 1 FROM workspace_members
       WHERE workspace_id = $1 AND principal_id = $2 AND kind = $3 AND removed_at IS NULL`,
      [workspace, principal, kind],
    );
    return rows.length > 0;
  }

  /** Current head joined to its revision; cross-workspace records are invisible. */
  async current(workspace: Uuid, kind: RecordKind, id: Uuid): Promise<RecordRow | null> {
    const rows = await this.rows<RecordRow>(
      `SELECT r.workspace_id, r.kind, r.id, r.revision, r.content, r.created_by, r.created_operation_id
       FROM record_heads h
       JOIN record_revisions r ON r.kind = h.kind AND r.id = h.id AND r.revision = h.revision
       WHERE h.workspace_id = $1 AND h.kind = $2 AND h.id = $3`,
      [workspace, kind, id],
    );
    return rows[0] ?? null;
  }

  async revision(
    workspace: Uuid,
    kind: RecordKind,
    id: Uuid,
    revision: number,
  ): Promise<RecordRow | null> {
    const rows = await this.rows<RecordRow>(
      `SELECT workspace_id, kind, id, revision, content, created_by, created_operation_id
       FROM record_revisions
       WHERE workspace_id = $1 AND kind = $2 AND id = $3 AND revision = $4`,
      [workspace, kind, id, revision],
    );
    return rows[0] ?? null;
  }

  async insertRevision(row: RecordRow): Promise<void> {
    await this.client.query(
      `INSERT INTO record_revisions
         (workspace_id, kind, id, revision, content, created_by, created_operation_id)
       VALUES ($1, $2, $3, $4, $5, $6, $7)`,
      [
        row.workspace_id,
        row.kind,
        row.id,
        row.revision,
        row.content,
        row.created_by,
        row.created_operation_id,
      ],
    );
  }

  async insertHead(workspace: Uuid, kind: RecordKind, id: Uuid, revision: number): Promise<void> {
    await this.client.query(
      `INSERT INTO record_heads (workspace_id, kind, id, revision) VALUES ($1, $2, $3, $4)`,
      [workspace, kind, id, revision],
    );
  }

  /** Conditional head update (D4): false when the expected revision is no longer current. */
  async advanceHead(
    workspace: Uuid,
    kind: RecordKind,
    id: Uuid,
    expected: number,
  ): Promise<boolean> {
    const result = await this.client.query(
      `UPDATE record_heads SET revision = revision + 1
       WHERE workspace_id = $1 AND kind = $2 AND id = $3 AND revision = $4`,
      [workspace, kind, id, expected],
    );
    return result.rowCount === 1;
  }

  /** Heads of relationships whose claim_ref is exactly this claim revision. */
  async relationshipsOnClaimRevision(
    workspace: Uuid,
    claimId: Uuid,
    claimRevision: number,
  ): Promise<RecordRow[]> {
    return this.rows<RecordRow>(
      `SELECT r.workspace_id, r.kind, r.id, r.revision, r.content, r.created_by, r.created_operation_id
       FROM record_heads h
       JOIN record_revisions r ON r.kind = h.kind AND r.id = h.id AND r.revision = h.revision
       WHERE h.workspace_id = $1 AND h.kind = 'EvidenceRelationship'
         AND r.content -> 'claim_ref' ->> 'id' = $2
         AND (r.content -> 'claim_ref' ->> 'revision')::int = $3
       ORDER BY r.id`,
      [workspace, claimId, claimRevision],
    );
  }

  /** Allocates the next per-workspace commit sequence as a decimal string. */
  async allocateSequence(workspace: Uuid): Promise<string> {
    const rows = await this.rows<{ last_sequence: string }>(
      `INSERT INTO workspace_sequences (workspace_id, last_sequence) VALUES ($1, 1)
       ON CONFLICT (workspace_id)
       DO UPDATE SET last_sequence = workspace_sequences.last_sequence + 1
       RETURNING last_sequence::text`,
      [workspace],
    );
    const row = rows[0];
    if (!row) throw new Error("sequence allocation returned no row");
    return row.last_sequence;
  }

  async insertCommit(input: CommitInput, sequence: string): Promise<void> {
    await this.client.query(
      `INSERT INTO commits
         (id, workspace_id, sequence, operation_ids, actor, on_behalf_of, job_id, authority_ref, effect)
       VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)`,
      [
        input.id,
        input.workspace_id,
        sequence,
        input.operation_ids,
        input.actor,
        input.on_behalf_of,
        input.job_id,
        input.authority_ref,
        input.effect,
      ],
    );
  }

  async insertOutbox(input: OutboxInput): Promise<void> {
    await this.client.query(
      `INSERT INTO outbox
         (event_id, workspace_id, commit_id, commit_sequence, operation_ids, effect, payload)
       VALUES ($1, $2, $3, $4, $5, $6, $7)`,
      [
        input.event_id,
        input.workspace_id,
        input.commit_id,
        input.commit_sequence,
        input.operation_ids,
        input.effect,
        input.payload,
      ],
    );
  }

  async insertOperation(row: OperationRow): Promise<void> {
    await this.client.query(
      `INSERT INTO operations
         (operation_id, workspace_id, actor_id, idempotency_key, request_digest, name, outcome,
          receipt, commit_id, parent_operation_id, envelope)
       VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)`,
      [
        row.operation_id,
        row.workspace_id,
        row.actor_id,
        row.idempotency_key,
        row.request_digest,
        row.name,
        row.outcome,
        row.receipt,
        row.commit_id,
        row.parent_operation_id,
        row.envelope,
      ],
    );
  }

  async findOperationByKey(
    workspace: Uuid,
    actor: Uuid,
    key: string,
  ): Promise<OperationRow | null> {
    const rows = await this.rows<OperationRow>(
      `SELECT * FROM operations WHERE workspace_id = $1 AND actor_id = $2 AND idempotency_key = $3`,
      [workspace, actor, key],
    );
    return rows[0] ?? null;
  }

  async strokeChunkCount(workspace: Uuid, strokeId: Uuid): Promise<number> {
    const rows = await this.rows<{ n: string }>(
      `SELECT count(*)::text AS n FROM stroke_chunks WHERE workspace_id = $1 AND stroke_id = $2`,
      [workspace, strokeId],
    );
    return Number(rows[0]?.n ?? 0);
  }

  async insertStrokeChunk(input: StrokeChunkInput): Promise<void> {
    await this.client.query(
      `INSERT INTO stroke_chunks
         (workspace_id, stroke_id, idx, id, points, digest, created_operation_id)
       VALUES ($1, $2, $3, $4, $5, $6, $7)`,
      [
        input.workspace_id,
        input.stroke_id,
        input.idx,
        input.id,
        JSON.stringify(input.points),
        input.digest,
        input.created_operation_id,
      ],
    );
  }
}

export class Db {
  constructor(readonly pool: pg.Pool) {}

  /**
   * Runs `fn` in one transaction. Serializable transactions are retried whole on
   * 40001, so `fn` must do no external work and must be safe to re-run.
   */
  async tx<T>(isolation: Isolation, fn: (tx: Tx) => Promise<T>): Promise<T> {
    for (let attempt = 1; ; attempt++) {
      const client = await this.pool.connect();
      try {
        await client.query(`BEGIN ISOLATION LEVEL ${isolation}`);
        const result = await fn(new Tx(client));
        await client.query("COMMIT");
        return result;
      } catch (error) {
        await client.query("ROLLBACK").catch(() => undefined);
        if (pgCode(error) !== SERIALIZATION_FAILURE) throw error;
        if (attempt >= MAX_ATTEMPTS) throw new SerializationRetryExhausted();
        await new Promise((resolve) => setTimeout(resolve, Math.random() * 10 * attempt));
      } finally {
        client.release();
      }
    }
  }

  async close(): Promise<void> {
    await this.pool.end();
  }
}
