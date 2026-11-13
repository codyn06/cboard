import type { CommitEffect, InkPoint, Principal, RecordKind, Uuid } from "@cboard/contracts";
import pg from "pg";
import { fromRow, specOf, toParams, type KindSpec } from "./kinds.js";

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

/** SQLSTATE raised by the migration 015 triggers when a write hits an archived project. */
export function isProjectArchived(error: unknown): boolean {
  return pgCode(error) === "CB451";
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

export interface SourceIdentity {
  scheme: "doi" | "arxiv" | "url";
  value: string;
}

export interface IngestedSnapshotInput {
  workspace_id: Uuid;
  id: Uuid;
  source_id: Uuid;
  retrieved_at: string;
  content_hash: string;
  parser_version: string;
  rights: string;
  retention_notes: string | null;
  media_type: string;
  text: string;
  created_by: Principal;
  created_operation_id: Uuid;
  locator: unknown;
  raw_content: Buffer | null;
  structure: unknown;
  parse_issues: unknown;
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

  private async recordRows(
    kind: RecordKind,
    spec: KindSpec,
    sql: string,
    params: unknown[],
  ): Promise<RecordRow[]> {
    const rows = await this.rows<Record<string, unknown>>(sql, params);
    return rows.map((row) => ({
      workspace_id: row["workspace_id"] as Uuid,
      kind,
      id: row["id"] as Uuid,
      revision: spec.heads ? (row["revision"] as number) : 1,
      content: fromRow(spec, row),
      created_by: row["created_by"] as Principal,
      created_operation_id: row["created_operation_id"] as Uuid,
    }));
  }

  /** Current head joined to its revision; every lookup is scoped by workspace (isolation). */
  async current(workspace: Uuid, kind: RecordKind, id: Uuid): Promise<RecordRow | null> {
    const spec = specOf(kind);
    const sql = spec.heads
      ? `SELECT r.* FROM ${spec.heads} h
         JOIN ${spec.table} r
           ON r.workspace_id = h.workspace_id AND r.id = h.id AND r.revision = h.revision
         WHERE h.workspace_id = $1 AND h.id = $2`
      : `SELECT * FROM ${spec.table} WHERE workspace_id = $1 AND id = $2`;
    const rows = await this.recordRows(kind, spec, sql, [workspace, id]);
    return rows[0] ?? null;
  }

  async revision(
    workspace: Uuid,
    kind: RecordKind,
    id: Uuid,
    revision: number,
  ): Promise<RecordRow | null> {
    const spec = specOf(kind);
    if (!spec.heads) return revision === 1 ? this.current(workspace, kind, id) : null;
    const rows = await this.recordRows(
      kind,
      spec,
      `SELECT * FROM ${spec.table} WHERE workspace_id = $1 AND id = $2 AND revision = $3`,
      [workspace, id, revision],
    );
    return rows[0] ?? null;
  }

  async insertRevision(row: RecordRow): Promise<void> {
    const spec = specOf(row.kind);
    if (!spec.heads && row.revision !== 1) {
      throw new Error(`${row.kind} is immutable and has no revision ${String(row.revision)}`);
    }
    const meta: [string, unknown][] = [
      ["workspace_id", row.workspace_id],
      ["id", row.id],
      ...(spec.heads ? ([["revision", row.revision]] as [string, unknown][]) : []),
      ["created_by", row.created_by],
      ["created_operation_id", row.created_operation_id],
    ];
    const names = [...meta.map(([name]) => name), ...spec.columns.map((c) => c.name)];
    const values = [...meta.map(([, value]) => value), ...toParams(spec, row.content)];
    await this.client.query(
      `INSERT INTO ${spec.table} (${names.join(", ")})
       VALUES (${names.map((_, i) => `$${String(i + 1)}`).join(", ")})`,
      values,
    );
  }

  /** Immutable kinds have no head pointer: the row itself is the current version. */
  async insertHead(workspace: Uuid, kind: RecordKind, id: Uuid, revision: number): Promise<void> {
    const spec = specOf(kind);
    if (!spec.heads) return;
    await this.client.query(
      `INSERT INTO ${spec.heads} (workspace_id, id, revision) VALUES ($1, $2, $3)`,
      [workspace, id, revision],
    );
  }

  /** Conditional head update (D4): false when the expected revision is no longer current. */
  async advanceHead(
    workspace: Uuid,
    kind: RecordKind,
    id: Uuid,
    expected: number,
  ): Promise<boolean> {
    const spec = specOf(kind);
    if (!spec.heads) return false;
    const result = await this.client.query(
      `UPDATE ${spec.heads} SET revision = revision + 1
       WHERE workspace_id = $1 AND id = $2 AND revision = $3`,
      [workspace, id, expected],
    );
    return result.rowCount === 1;
  }

  /** Heads of relationships whose claim_ref is exactly this claim revision. */
  async relationshipsOnClaimRevision(
    workspace: Uuid,
    claimId: Uuid,
    claimRevision: number,
  ): Promise<RecordRow[]> {
    return this.recordRows(
      "EvidenceRelationship",
      specOf("EvidenceRelationship"),
      `SELECT r.* FROM evidence_relationship_heads h
       JOIN evidence_relationships r
         ON r.workspace_id = h.workspace_id AND r.id = h.id AND r.revision = h.revision
       WHERE h.workspace_id = $1 AND r.claim_id = $2 AND r.claim_revision = $3
       ORDER BY r.id`,
      [workspace, claimId, claimRevision],
    );
  }

  /** Number of stored versions (all revisions) of the given kinds in one workspace. */
  async countVersions(workspace: Uuid, kinds: readonly RecordKind[]): Promise<number> {
    let total = 0;
    for (const kind of kinds) {
      const rows = await this.rows<{ n: string }>(
        `SELECT count(*)::text AS n FROM ${specOf(kind).table} WHERE workspace_id = $1`,
        [workspace],
      );
      total += Number(rows[0]?.n ?? 0);
    }
    return total;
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

  /** Serializes concurrent transactions that share `key` until this one ends. */
  async advisoryLock(key: string): Promise<void> {
    await this.client.query(`SELECT pg_advisory_xact_lock(hashtextextended($1, 0))`, [key]);
  }

  async findSourceIdentities(
    workspace: Uuid,
    identities: readonly SourceIdentity[],
  ): Promise<(SourceIdentity & { source_id: Uuid })[]> {
    if (identities.length === 0) return [];
    return this.rows(
      `SELECT scheme, value, source_id FROM source_identities
       WHERE workspace_id = $1
         AND (scheme, value) IN (SELECT * FROM unnest($2::text[], $3::text[]))`,
      [workspace, identities.map((i) => i.scheme), identities.map((i) => i.value)],
    );
  }

  /** Claims identities for a source; returns how many were newly inserted. */
  async insertSourceIdentities(
    workspace: Uuid,
    identities: readonly SourceIdentity[],
    sourceId: Uuid,
    operationId: Uuid,
  ): Promise<number> {
    const result = await this.client.query(
      `INSERT INTO source_identities
         (workspace_id, scheme, value, source_id, origin, created_operation_id)
       SELECT $1, scheme, value, $4, 'operation', $5
       FROM unnest($2::text[], $3::text[]) AS w(scheme, value)
       ON CONFLICT DO NOTHING RETURNING scheme`,
      [
        workspace,
        identities.map((i) => i.scheme),
        identities.map((i) => i.value),
        sourceId,
        operationId,
      ],
    );
    return result.rows.length;
  }

  async sourceHeadRevision(workspace: Uuid, id: Uuid): Promise<number | null> {
    const rows = await this.rows<{ revision: number }>(
      `SELECT revision FROM source_heads WHERE workspace_id = $1 AND id = $2`,
      [workspace, id],
    );
    return rows[0]?.revision ?? null;
  }

  /** Raw bytes frozen for an ingestion request that has not yet been committed. */
  async frozenIngestionRaw(
    workspace: Uuid,
    principal: Uuid,
    idempotencyKey: string,
  ): Promise<Buffer | null> {
    const rows = await this.rows<{ frozen_raw_content: Buffer | null }>(
      `SELECT frozen_raw_content FROM ingestion_requests
       WHERE workspace_id = $1 AND principal_id = $2 AND idempotency_key = $3
         AND state = 'frozen'`,
      [workspace, principal, idempotencyKey],
    );
    return rows[0]?.frozen_raw_content ?? null;
  }

  /** SourceSnapshot with the ingest columns (migration 003); snapshots are insert-only. */
  async insertIngestedSnapshot(row: IngestedSnapshotInput): Promise<void> {
    await this.client.query(
      `INSERT INTO source_snapshots
         (workspace_id, id, source_id, retrieved_at, content_hash, parser_version, rights,
          retention_notes, media_type, text, created_by, created_operation_id, locator,
          raw_content, structure, parse_issues)
       VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16)`,
      [
        row.workspace_id,
        row.id,
        row.source_id,
        row.retrieved_at,
        row.content_hash,
        row.parser_version,
        row.rights,
        row.retention_notes,
        row.media_type,
        row.text,
        JSON.stringify(row.created_by),
        row.created_operation_id,
        row.locator === null ? null : JSON.stringify(row.locator),
        row.raw_content,
        row.structure === null ? null : JSON.stringify(row.structure),
        row.parse_issues === null ? null : JSON.stringify(row.parse_issues),
      ],
    );
  }

  async strokeChunkCount(workspace: Uuid, strokeId: Uuid): Promise<number> {
    const rows = await this.rows<{ n: string }>(
      `SELECT count(*)::text AS n FROM stroke_chunks WHERE workspace_id = $1 AND stroke_id = $2`,
      [workspace, strokeId],
    );
    return Number(rows[0]?.n ?? 0);
  }

  /** All stored raw points of a stroke in chunk order. */
  async strokePoints(workspace: Uuid, strokeId: Uuid): Promise<InkPoint[]> {
    const rows = await this.rows<{ points: InkPoint[] }>(
      `SELECT points FROM stroke_chunks WHERE workspace_id = $1 AND stroke_id = $2 ORDER BY idx`,
      [workspace, strokeId],
    );
    return rows.flatMap((r) => r.points);
  }

  /** Stored digest of one chunk, or null when that chunk index does not exist. */
  async strokeChunkDigest(workspace: Uuid, strokeId: Uuid, idx: number): Promise<string | null> {
    const rows = await this.rows<{ digest: string }>(
      `SELECT digest FROM stroke_chunks WHERE workspace_id = $1 AND stroke_id = $2 AND idx = $3`,
      [workspace, strokeId, idx],
    );
    return rows[0]?.digest ?? null;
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
      let discard = false;
      try {
        await client.query(`BEGIN ISOLATION LEVEL ${isolation}`);
        const result = await fn(new Tx(client));
        await client.query("COMMIT");
        return result;
      } catch (error) {
        // A failed ROLLBACK leaves the session mid-transaction: destroy it, never pool it.
        discard = await client.query("ROLLBACK").then(
          () => false,
          () => true,
        );
        if (pgCode(error) !== SERIALIZATION_FAILURE) throw error;
        if (attempt >= MAX_ATTEMPTS) throw new SerializationRetryExhausted();
        await new Promise((resolve) => setTimeout(resolve, Math.random() * 10 * attempt));
      } finally {
        client.release(discard);
      }
    }
  }

  async close(): Promise<void> {
    await this.pool.end();
  }
}
