import {
  decideAccept,
  type AuthorKind,
  type ElementMeta,
  type Mode,
  type RejectReason,
  type ServerMessage,
  type Surface,
  type WireElement,
} from "@cboard/board-protocol";
import type pg from "pg";

/** Database side of board sync. Every query runs as the runtime role (migration 007 grants). */

const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
export const isUuid = (value: string): boolean => UUID.test(value);

type Queryable = pg.Pool | pg.PoolClient;

export interface BoardAccess {
  boardId: string;
  projectId: string;
  surface: Surface;
  /** null: the caller may not see this board. */
  mode: Mode | null;
}

const WRITER_ROLES = new Set(["owner", "admin", "editor"]);

/**
 * Effective mode from project membership: owner/admin/editor edit, viewer reads, removed
 * members are non-members; non-members (and anonymous callers) read public projects only.
 * Archived boards and boards of archived projects are read-only.
 */
export function modeFor(role: string | null, visibility: string, archived: boolean): Mode | null {
  let mode: Mode | null = null;
  if (role !== null && WRITER_ROLES.has(role)) mode = "edit";
  else if (role === "viewer" || visibility === "public") mode = "read";
  return mode === "edit" && archived ? "read" : mode;
}

export async function boardAccess(
  db: Queryable,
  boardId: string,
  userId: string | null,
): Promise<BoardAccess | null> {
  if (!isUuid(boardId)) return null;
  const { rows } = await db.query<{
    project_id: string;
    surface: Surface;
    archived: boolean;
    visibility: string;
    role: string | null;
    project_archived: boolean;
  }>(
    `SELECT b.project_id, b.surface, b.archived, p.visibility, m.role,
            (p.archived_at IS NOT NULL) AS project_archived
       FROM whiteboards b JOIN projects p ON p.id = b.project_id
       LEFT JOIN project_members m
         ON m.project_id = b.project_id AND m.user_id = $2 AND m.removed_at IS NULL
      WHERE b.id = $1`,
    [boardId, userId],
  );
  const row = rows[0];
  if (!row) return null;
  return {
    boardId,
    projectId: row.project_id,
    surface: row.surface,
    mode: modeFor(row.role, row.visibility, row.archived || row.project_archived),
  };
}

export async function projectMode(
  db: Queryable,
  projectId: string,
  userId: string | null,
): Promise<Mode | null> {
  if (!isUuid(projectId)) return null;
  const { rows } = await db.query<{
    visibility: string;
    role: string | null;
    archived: boolean;
  }>(
    `SELECT p.visibility, m.role, (p.archived_at IS NOT NULL) AS archived FROM projects p
       LEFT JOIN project_members m
         ON m.project_id = p.id AND m.user_id = $2 AND m.removed_at IS NULL
      WHERE p.id = $1`,
    [projectId, userId],
  );
  const row = rows[0];
  return row ? modeFor(row.role, row.visibility, row.archived) : null;
}

interface ElementRow {
  element_id: string;
  version: number;
  version_nonce: number;
  index: string | null;
  is_deleted: boolean;
  data: Record<string, unknown>;
  author_kind: AuthorKind;
  last_editor_kind: AuthorKind;
  seq: string;
}
const ELEMENT_COLUMNS =
  "element_id, version, version_nonce, index, is_deleted, data, author_kind, last_editor_kind, seq";

/** Sync columns are authoritative over the stored JSON. */
function toWire(row: ElementRow): WireElement {
  return {
    ...row.data,
    id: row.element_id,
    version: row.version,
    versionNonce: row.version_nonce,
    index: row.index,
    isDeleted: row.is_deleted,
  } as WireElement;
}

function metaOf(row: ElementRow): ElementMeta {
  return {
    authorKind: row.author_kind,
    lastEditorKind: row.last_editor_kind,
    seq: Number(row.seq),
  };
}

export interface ElementSet {
  seq: number;
  elements: WireElement[];
  meta: Record<string, ElementMeta>;
}

function collect(seq: number, rows: ElementRow[]): ElementSet {
  // No prototype: an element id such as "__proto__" stays an ordinary key.
  const meta = Object.create(null) as Record<string, ElementMeta>;
  for (const row of rows) meta[row.element_id] = metaOf(row);
  return { seq, elements: rows.map(toWire), meta };
}

async function boardSeq(db: Queryable, boardId: string): Promise<number> {
  const { rows } = await db.query<{ seq: string }>(
    "SELECT seq FROM whiteboard_seq WHERE board_id = $1",
    [boardId],
  );
  return Number(rows[0]?.seq ?? 0);
}

export function currentSeq(pool: pg.Pool, boardId: string): Promise<number> {
  return boardSeq(pool, boardId);
}

async function inTransaction<T>(
  pool: pg.Pool,
  begin: string,
  fn: (client: pg.PoolClient) => Promise<T>,
): Promise<T> {
  const client = await pool.connect();
  let discard = false;
  try {
    await client.query(begin);
    const result = await fn(client);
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

/**
 * Full snapshot when `lastSeq` is null or ahead of the board (unknown history); otherwise
 * only elements changed after `lastSeq`. Tombstones are included so deletions propagate.
 */
export function snapshot(pool: pg.Pool, boardId: string, lastSeq: number | null) {
  return inTransaction(pool, "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY", async (db) => {
    const seq = await boardSeq(db, boardId);
    const since = lastSeq === null || lastSeq > seq ? -1 : lastSeq;
    const { rows } = await db.query<ElementRow>(
      `SELECT ${ELEMENT_COLUMNS} FROM whiteboard_elements
        WHERE board_id = $1 AND seq > $2 ORDER BY seq`,
      [boardId, since],
    );
    return collect(seq, rows);
  });
}

/**
 * Rows changed after `since` with the board seq they are consistent with. Committed seq
 * values form a prefix (the seq counter row is locked until each writer commits), so
 * advancing a broadcast cursor to the returned seq never skips a row.
 */
export function changesSince(pool: pg.Pool, boardId: string, since: number) {
  return snapshot(pool, boardId, since);
}

/** Current stored copies of `ids` plus the board seq (used to answer refused batches). */
export async function current(pool: pg.Pool, boardId: string, ids: string[]) {
  return inTransaction(pool, "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY", async (db) => {
    const seq = await boardSeq(db, boardId);
    const { rows } = await db.query<ElementRow>(
      `SELECT ${ELEMENT_COLUMNS} FROM whiteboard_elements
        WHERE board_id = $1 AND element_id = ANY($2::text[])`,
      [boardId, ids],
    );
    const byId = new Map(rows.map((row) => [row.element_id, toWire(row)]));
    return { seq, byId };
  });
}

export function refusedAck(
  clientOpId: string,
  elements: WireElement[],
  reason: RejectReason,
  state: { seq: number; byId?: Map<string, WireElement> },
): Extract<ServerMessage, { type: "ack" }> {
  return {
    type: "ack",
    clientOpId,
    seq: state.seq,
    accepted: [],
    rejected: elements.map((e) => ({
      id: e.id,
      reason,
      current: state.byId?.get(e.id) ?? null,
    })),
  };
}

const INT4_MIN = -2147483648;
const INT4_MAX = 2147483647;
/** Lone UTF-16 surrogates and NUL are valid JS strings that jsonb rejects. */
const LONE_SURROGATE = /[\ud800-\udbff](?![\udc00-\udfff])|(?<![\ud800-\udbff])[\udc00-\udfff]/;
const unstorable = (text: string) => text.includes("\0") || LONE_SURROGATE.test(text);

/** True for unstorable text anywhere in `value`, or nesting deeper than 64 levels. */
function hasUnstorableText(value: unknown, depth = 0): boolean {
  if (typeof value === "string") return unstorable(value);
  if (typeof value !== "object" || value === null) return false;
  if (depth > 64) return true;
  for (const [key, child] of Object.entries(value))
    if (unstorable(key) || hasUnstorableText(child, depth + 1)) return true;
  return false;
}

/**
 * Values the wire schema allows but the table cannot store: integers outside int4 (version
 * must stay below INT4_MAX so an accepted tie can still be bumped) and unstorable text.
 * Size against the jsonb::text CHECK is left to the database (see applyOps).
 */
export function elementProblem(e: WireElement): RejectReason | null {
  if (e.version >= INT4_MAX || e.versionNonce < INT4_MIN || e.versionNonce > INT4_MAX)
    return "invalid";
  return hasUnstorableText(e) ? "invalid" : null;
}

/** Errors caused by one element's values: data exceptions and CHECK violations. */
function elementErrorReason(error: unknown): RejectReason | null {
  const code = (error as { code?: unknown }).code;
  if (code === "23514") return "too_large"; // the data octet_length CHECK
  if (typeof code === "string" && code.startsWith("22")) return "invalid";
  return null;
}

export type ApplyResult =
  | {
      kind: "applied";
      ack: Extract<ServerMessage, { type: "ack" }>;
      /** element id → seq of the row this batch wrote. */
      written: Map<string, number>;
    }
  /** The caller lost edit permission; nothing was written. */
  | { kind: "refused"; mode: Mode | null };

/**
 * Applies one ops batch from a human socket in one transaction and always yields one ack
 * for the batch. Board writers are serialized with an advisory lock (all processes) and the
 * touched rows are locked FOR UPDATE; the caller's permission is re-read inside the same
 * transaction, so no write commits after a revocation. Per element: decideAccept against
 * the stored (version, versionNonce, lastEditorKind); an accepted tie is stored as
 * stored.version + 1. Elements the table cannot store are rejected per element: obvious
 * cases before writing, the rest (e.g. jsonb::text over the size CHECK) by retrying the
 * batch with a savepoint around each element write.
 */
export async function applyOps(
  pool: pg.Pool,
  boardId: string,
  userId: string,
  clientOpId: string,
  elements: WireElement[],
): Promise<ApplyResult> {
  try {
    return await applyOnce(pool, boardId, userId, clientOpId, elements, false);
  } catch (error) {
    if (elementErrorReason(error) === null) throw error;
    return applyOnce(pool, boardId, userId, clientOpId, elements, true);
  }
}

function applyOnce(
  pool: pg.Pool,
  boardId: string,
  userId: string,
  clientOpId: string,
  elements: WireElement[],
  savepoints: boolean,
): Promise<ApplyResult> {
  return inTransaction(pool, "BEGIN ISOLATION LEVEL READ COMMITTED", async (db) => {
    await db.query("SELECT pg_advisory_xact_lock(hashtextextended('whiteboard:' || $1, 0))", [
      boardId,
    ]);
    const access = await boardAccess(db, boardId, userId);
    if (access?.mode !== "edit") return { kind: "refused", mode: access?.mode ?? null };
    const ids = [...new Set(elements.map((e) => e.id))].sort();
    const { rows } = await db.query<ElementRow>(
      `SELECT ${ELEMENT_COLUMNS} FROM whiteboard_elements
        WHERE board_id = $1 AND element_id = ANY($2::text[]) ORDER BY element_id FOR UPDATE`,
      [boardId, ids],
    );
    const stored = new Map(rows.map((row) => [row.element_id, row]));
    const written = new Map<string, number>();
    const ack: Extract<ServerMessage, { type: "ack" }> = {
      type: "ack",
      clientOpId,
      seq: 0,
      accepted: [],
      rejected: [],
    };
    for (const incoming of elements) {
      const row = stored.get(incoming.id) ?? null;
      const problem = elementProblem(incoming);
      if (problem) {
        ack.rejected.push({ id: incoming.id, reason: problem, current: row && toWire(row) });
        continue;
      }
      const decision = decideAccept(
        row
          ? {
              version: row.version,
              versionNonce: row.version_nonce,
              lastEditorKind: row.last_editor_kind,
            }
          : null,
        incoming,
        "human",
      );
      if (decision === "duplicate" && row) {
        ack.accepted.push({ id: incoming.id, version: row.version });
        continue;
      }
      if (decision === "stale" && row) {
        ack.rejected.push({ id: incoming.id, reason: "stale", current: toWire(row) });
        continue;
      }
      const tie = row !== null && incoming.version === row.version;
      const version = tie ? row.version + 1 : incoming.version;
      const params = [
        boardId,
        incoming.id,
        version,
        incoming.versionNonce,
        incoming.index,
        incoming.isDeleted,
        JSON.stringify({ ...incoming, version }),
        userId,
      ];
      const write = () =>
        row
          ? db.query<ElementRow>(
              `UPDATE whiteboard_elements
                  SET version = $3, version_nonce = $4, index = $5, is_deleted = $6, data = $7,
                      last_editor_kind = 'human', last_editor_id = $8
                WHERE board_id = $1 AND element_id = $2 RETURNING ${ELEMENT_COLUMNS}`,
              params,
            )
          : db.query<ElementRow>(
              `INSERT INTO whiteboard_elements
                 (board_id, element_id, version, version_nonce, index, is_deleted, data,
                  author_kind, author_id, last_editor_kind, last_editor_id)
               VALUES ($1, $2, $3, $4, $5, $6, $7, 'human', $8, 'human', $8)
               RETURNING ${ELEMENT_COLUMNS}`,
              params,
            );
      let saved: ElementRow | undefined;
      if (savepoints) {
        await db.query("SAVEPOINT element_write");
        try {
          saved = (await write()).rows[0];
          await db.query("RELEASE SAVEPOINT element_write");
        } catch (error) {
          const reason = elementErrorReason(error);
          if (reason === null) throw error;
          await db.query("ROLLBACK TO SAVEPOINT element_write");
          ack.rejected.push({ id: incoming.id, reason, current: row && toWire(row) });
          continue;
        }
      } else {
        saved = (await write()).rows[0];
      }
      if (!saved) throw new Error("element write returned no row");
      stored.set(incoming.id, saved);
      written.set(incoming.id, Number(saved.seq));
      ack.accepted.push(
        tie
          ? { id: incoming.id, version: saved.version, element: toWire(saved) }
          : { id: incoming.id, version: saved.version },
      );
    }
    ack.seq = await boardSeq(db, boardId);
    return { kind: "applied", ack, written };
  });
}

export interface StoredFile {
  mime: string;
  data: Buffer;
}

export async function readFile(
  pool: pg.Pool,
  boardId: string,
  sha256: string,
): Promise<StoredFile | null> {
  const { rows } = await pool.query<StoredFile>(
    "SELECT mime, data FROM whiteboard_files WHERE board_id = $1 AND sha256 = $2",
    [boardId, sha256],
  );
  return rows[0] ?? null;
}

export type FileWrite =
  { kind: "stored"; existed: boolean; mime: string; byteSize: number } | { kind: "quota" };

/** Idempotent insert; the migration-007 trigger enforces the per-project quota. */
export async function writeFile(
  pool: pg.Pool,
  boardId: string,
  sha256: string,
  mime: string,
  data: Buffer,
  userId: string,
): Promise<FileWrite> {
  const existing = await pool.query<{ mime: string; byte_size: number }>(
    "SELECT mime, byte_size FROM whiteboard_files WHERE board_id = $1 AND sha256 = $2",
    [boardId, sha256],
  );
  const found = existing.rows[0];
  if (found) return { kind: "stored", existed: true, mime: found.mime, byteSize: found.byte_size };
  try {
    const inserted = await pool.query(
      `INSERT INTO whiteboard_files (board_id, sha256, mime, byte_size, data, created_by, author_kind)
       VALUES ($1, $2, $3, $4, $5, $6, 'human') ON CONFLICT (board_id, sha256) DO NOTHING`,
      [boardId, sha256, mime, data.length, data, userId],
    );
    return { kind: "stored", existed: inserted.rowCount === 0, mime, byteSize: data.length };
  } catch (error) {
    const e = error as { code?: string; message?: string };
    if (e.code === "23514" && e.message?.includes("quota")) return { kind: "quota" };
    throw error;
  }
}
