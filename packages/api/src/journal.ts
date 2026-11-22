import { randomUUID } from "node:crypto";
import { AccessError, AccessService, type GraphPrincipal } from "@cboard/access";
import type pg from "pg";

/**
 * Project journals (migration 019): a "human" and an "ai" journal per project, in their own table
 * (never the graph). People write the human journal, agents the AI one; only an entry's author
 * edits, archives ("deletes") or ticks it done. Shared by the HTTP routes and the MCP tools.
 * Access is decided by the journal.read / journal.write Cedar actions; outsiders get not_found.
 */
export type JournalSide = "human" | "ai";
export const JOURNAL_KINDS = ["did", "plan", "idea", "note"] as const;
export type JournalKind = (typeof JOURNAL_KINDS)[number];
export const JOURNAL_LIMITS = { title: 200, body: 20000, tags: 10, tag: 40 } as const;
export const JOURNAL_DEFAULT_PAGE = 50;
export const JOURNAL_MAX_PAGE = 200;

export interface JournalEntry {
  id: string;
  project_id: string;
  journal: JournalSide;
  /** User id for people, agent client id for agents (as for board elements). */
  author_id: string;
  author_kind: "human" | "agent";
  kind: JournalKind;
  title: string;
  body_md: string;
  tags: string[];
  done_at: Date | null;
  created_at: Date;
  updated_at: Date;
}

export interface JournalNew {
  kind?: unknown;
  title?: unknown;
  body_md?: unknown;
  tags?: unknown;
}
export interface JournalPatch {
  title?: unknown;
  body_md?: unknown;
  tags?: unknown;
  done?: unknown;
}
export interface JournalQuery {
  journal?: unknown;
  kind?: unknown;
  since?: unknown;
  limit?: unknown;
  cursor?: unknown;
}

const COLUMNS =
  "id, project_id, journal, author_id, author_kind, kind, title, body_md, tags, done_at, created_at, updated_at";
const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
const bad = (message: string) => new AccessError(400, message);

/** Strings go to PostgreSQL text: NUL is not storable. Lengths count UTF-16 units (never looser than the database). */
function text(value: unknown, name: string, min: number, max: number, trim: boolean): string {
  if (typeof value !== "string") throw bad(`INVALID_${name.toUpperCase()}`);
  const out = trim ? value.trim() : value;
  if (out.length < min || out.length > max || out.includes("\x00"))
    throw bad(`INVALID_${name.toUpperCase()}`);
  return out;
}
function tagList(value: unknown): string[] {
  if (!Array.isArray(value) || value.length > JOURNAL_LIMITS.tags) throw bad("INVALID_TAGS");
  return value.map((t) => text(t, "tags", 1, JOURNAL_LIMITS.tag, true));
}
function oneOf<T extends string>(value: unknown, allowed: readonly T[], name: string): T {
  if (typeof value !== "string" || !allowed.includes(value as T))
    throw bad(`INVALID_${name.toUpperCase()}`);
  return value as T;
}

export class JournalService {
  private readonly access: AccessService;
  constructor(
    private readonly pool: pg.Pool,
    access?: AccessService,
  ) {
    this.access = access ?? new AccessService(pool);
  }

  private async tx<T>(fn: (c: pg.PoolClient) => Promise<T>): Promise<T> {
    const c = await this.pool.connect();
    let discard = false;
    try {
      await c.query("BEGIN");
      const result = await fn(c);
      await c.query("COMMIT");
      return result;
    } catch (e) {
      // A failed ROLLBACK leaves the session mid-transaction: destroy it, never pool it.
      discard = await c.query("ROLLBACK").then(
        () => false,
        () => true,
      );
      throw e;
    } finally {
      c.release(discard);
    }
  }

  /** Who the caller writes as: people write the human journal, agents the AI one. */
  private static who(principal: GraphPrincipal): {
    side: JournalSide;
    kind: "human" | "agent";
    id: string;
  } {
    if (principal.kind === "human") return { side: "human", kind: "human", id: principal.id };
    if (principal.kind === "agent") return { side: "ai", kind: "agent", id: principal.id };
    throw new AccessError(404, "not_found");
  }

  async list(principal: GraphPrincipal, projectId: string, query: JournalQuery = {}) {
    return this.tx(async (c) => {
      await this.access.authorize(principal, projectId, "journal.read", c);
      const params: unknown[] = [projectId];
      const where = ["project_id = $1", "archived_at IS NULL"];
      const add = (sql: string, value: unknown) => {
        params.push(value);
        where.push(sql.replace("?", `$${String(params.length)}`));
      };
      if (query.journal !== undefined)
        add("journal = ?", oneOf(query.journal, ["human", "ai"], "journal"));
      if (query.kind !== undefined) add("kind = ?", oneOf(query.kind, JOURNAL_KINDS, "kind"));
      if (query.since !== undefined) {
        const at = typeof query.since === "string" ? new Date(query.since) : new Date(Number.NaN);
        if (Number.isNaN(at.getTime())) throw bad("INVALID_SINCE");
        add("created_at >= ?", at);
      }
      if (query.cursor !== undefined) {
        if (typeof query.cursor !== "string" || !UUID.test(query.cursor))
          throw bad("INVALID_CURSOR");
        const found = await c.query(
          "SELECT 1 FROM journal_entries WHERE id = $1 AND project_id = $2",
          [query.cursor, projectId],
        );
        if (!found.rowCount) throw bad("INVALID_CURSOR");
        // Compare in SQL: a JS Date would truncate the microseconds and skip same-millisecond rows.
        params.push(query.cursor);
        const p = `$${String(params.length)}`;
        where.push(
          `(created_at, id) < (SELECT created_at, id FROM journal_entries WHERE id = ${p} AND project_id = $1)`,
        );
      }
      const limit = query.limit ?? JOURNAL_DEFAULT_PAGE;
      if (
        typeof limit !== "number" ||
        !Number.isInteger(limit) ||
        limit < 1 ||
        limit > JOURNAL_MAX_PAGE
      )
        throw bad("INVALID_LIMIT");
      params.push(limit + 1);
      const rows = (
        await c.query<JournalEntry>(
          `SELECT ${COLUMNS} FROM journal_entries WHERE ${where.join(" AND ")}
            ORDER BY created_at DESC, id DESC LIMIT $${String(params.length)}`,
          params,
        )
      ).rows;
      const entries = rows.slice(0, limit);
      return { entries, next_cursor: rows.length > limit ? (entries.at(-1)?.id ?? null) : null };
    });
  }

  async create(
    principal: GraphPrincipal,
    projectId: string,
    input: JournalNew,
  ): Promise<JournalEntry> {
    return this.tx(async (c) => {
      const who = JournalService.who(principal);
      await this.access.authorize(principal, projectId, "journal.write", c, who.side);
      const kind = oneOf(input.kind, JOURNAL_KINDS, "kind");
      const title = text(input.title, "title", 1, JOURNAL_LIMITS.title, true);
      const body =
        input.body_md === undefined
          ? ""
          : text(input.body_md, "body_md", 0, JOURNAL_LIMITS.body, false);
      const tags = input.tags === undefined ? [] : tagList(input.tags);
      return (
        await c.query<JournalEntry>(
          `INSERT INTO journal_entries(id, project_id, journal, author_kind, author_id, kind, title, body_md, tags)
           VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9) RETURNING ${COLUMNS}`,
          [randomUUID(), projectId, who.side, who.kind, who.id, kind, title, body, tags],
        )
      ).rows[0] as JournalEntry;
    });
  }

  /** The caller's own live entry, locked. Outsiders: not_found; other people's entries: forbidden. */
  private async own(
    c: pg.PoolClient,
    principal: GraphPrincipal,
    projectId: string,
    entryId: string,
  ): Promise<JournalEntry> {
    await this.access.authorize(principal, projectId, "journal.read", c);
    const row = UUID.test(entryId)
      ? (
          await c.query<JournalEntry>(
            `SELECT ${COLUMNS} FROM journal_entries
              WHERE id = $1 AND project_id = $2 AND archived_at IS NULL FOR UPDATE`,
            [entryId, projectId],
          )
        ).rows[0]
      : undefined;
    if (!row) throw new AccessError(404, "not_found");
    // Role, scope, side and archived project are decided by the policy for the entry's own side.
    await this.access.authorize(principal, projectId, "journal.write", c, row.journal);
    const who = JournalService.who(principal);
    if (row.author_kind !== who.kind || row.author_id !== who.id)
      throw new AccessError(403, "forbidden");
    return row;
  }

  async update(
    principal: GraphPrincipal,
    projectId: string,
    entryId: string,
    patch: JournalPatch,
  ): Promise<JournalEntry> {
    return this.tx(async (c) => {
      const row = await this.own(c, principal, projectId, entryId);
      const sets: string[] = [];
      const params: unknown[] = [row.id];
      const set = (column: string, value: unknown) => {
        params.push(value);
        sets.push(`${column} = $${String(params.length)}`);
      };
      if (patch.title !== undefined)
        set("title", text(patch.title, "title", 1, JOURNAL_LIMITS.title, true));
      if (patch.body_md !== undefined)
        set("body_md", text(patch.body_md, "body_md", 0, JOURNAL_LIMITS.body, false));
      if (patch.tags !== undefined) set("tags", tagList(patch.tags));
      if (patch.done !== undefined) {
        if (typeof patch.done !== "boolean") throw bad("INVALID_DONE");
        if (row.kind !== "plan") throw bad("DONE_ONLY_FOR_PLANS");
        set("done_at", patch.done ? (row.done_at ?? new Date()) : null);
      }
      if (sets.length === 0) throw bad("NOTHING_TO_UPDATE");
      return (
        await c.query<JournalEntry>(
          `UPDATE journal_entries SET ${sets.join(", ")} WHERE id = $1 RETURNING ${COLUMNS}`,
          params,
        )
      ).rows[0] as JournalEntry;
    });
  }

  /** Ticks a plan done or open; without `done` it flips the current state. */
  async setDone(
    principal: GraphPrincipal,
    projectId: string,
    entryId: string,
    done?: unknown,
  ): Promise<JournalEntry> {
    if (done !== undefined && typeof done !== "boolean") throw bad("INVALID_DONE");
    return this.tx(async (c) => {
      const row = await this.own(c, principal, projectId, entryId);
      if (row.kind !== "plan") throw bad("DONE_ONLY_FOR_PLANS");
      const next = done ?? row.done_at === null;
      return (
        await c.query<JournalEntry>(
          `UPDATE journal_entries SET done_at = $2 WHERE id = $1 RETURNING ${COLUMNS}`,
          [row.id, next ? (row.done_at ?? new Date()) : null],
        )
      ).rows[0] as JournalEntry;
    });
  }

  /** Soft delete: the entry is archived (hidden from lists, frozen), never removed. */
  async remove(principal: GraphPrincipal, projectId: string, entryId: string): Promise<void> {
    await this.tx(async (c) => {
      const row = await this.own(c, principal, projectId, entryId);
      await c.query("UPDATE journal_entries SET archived_at = now() WHERE id = $1", [row.id]);
    });
  }
}
