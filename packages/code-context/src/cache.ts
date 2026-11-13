import { createHash, randomUUID } from "node:crypto";
import { mkdirSync, readFileSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { homedir } from "node:os";
import { join } from "node:path";

/** Key-value store for the heads read at the previous sync (#145). */
export interface HeadStore {
  get(key: string): string | undefined;
  set(key: string, value: string): void;
}

/** One file per key under the user cache directory; a missing or unreadable file is a cache miss. */
export function fileHeadStore(
  dir = join(
    process.env.XDG_CACHE_HOME || process.env.LOCALAPPDATA || join(homedir(), ".cache"),
    "cboard",
    "sync",
  ),
): HeadStore {
  const file = (key: string) => join(dir, `${createHash("sha256").update(key).digest("hex")}.json`);
  return {
    get(key) {
      try {
        return readFileSync(file(key), "utf8");
      } catch {
        return undefined;
      }
    },
    set(key, value) {
      mkdirSync(dir, { recursive: true, mode: 0o700 });
      const target = file(key);
      const tmp = `${target}.${randomUUID()}.tmp`;
      try {
        writeFileSync(tmp, value, { mode: 0o600 });
        renameSync(tmp, target);
      } catch (error) {
        rmSync(tmp, { force: true });
        throw error;
      }
    },
  };
}

interface Cached<T> {
  v: 1;
  revision: number;
  rows: T[];
}

function parse<T>(raw: string | undefined): Cached<T> | undefined {
  if (raw === undefined) return undefined;
  try {
    const value = JSON.parse(raw) as Partial<Cached<T>> | null;
    if (
      value?.v === 1 &&
      typeof value.revision === "number" &&
      Number.isInteger(value.revision) &&
      value.revision >= 0 &&
      Array.isArray(value.rows) &&
      value.rows.every(
        (r: unknown) =>
          !!r &&
          typeof r === "object" &&
          typeof (r as Head).id === "string" &&
          Number.isInteger((r as Head).revision) &&
          typeof (r as Head).lifecycle === "string",
      )
    )
      return value as Cached<T>;
  } catch {
    /* unparseable: read in full */
  }
  return undefined;
}

interface Head {
  id: string;
  revision: number;
  lifecycle: string;
}

/** A 400 is how a server without `since` support answers (duck-typed: api.ts imports this module). */
const rejectsSince = (error: unknown) =>
  error instanceof Error && (error as Error & { status?: unknown }).status === 400;

/**
 * Active heads for `key`. The stored copy is a mirror refreshed from the server by revision: only
 * rows written after the stored revision are fetched and merged (higher row revision wins).
 * Anything doubtful - no or invalid entry, a server that rejects `since`, a server revision
 * behind the stored one, or `fresh` - reads everything again.
 * `steady` is true only for a delta read that brought back no row: every active row it added is
 * new at revision 1. Callers use it to tell when visibility that depends on these rows changed.
 */
export async function readHeads<T extends Head>(
  store: HeadStore | undefined,
  key: string,
  fetch: (since?: number) => Promise<{ rows: T[]; revision: number }>,
  fresh = false,
): Promise<{ rows: T[]; steady: boolean }> {
  const cached = fresh ? undefined : parse<T>(store?.get(key));
  let result: { rows: T[]; revision: number } | undefined;
  let merged = new Map<string, T>();
  if (cached) {
    try {
      const delta = await fetch(cached.revision);
      if (delta.revision >= cached.revision) {
        result = delta;
        merged = new Map(cached.rows.map((r) => [r.id, r]));
      }
    } catch (error) {
      if (!rejectsSince(error)) throw error;
    }
  }
  let steady = !!result;
  result ??= await fetch();
  for (const row of result.rows) {
    const old = merged.get(row.id);
    if (old && row.revision < old.revision) continue;
    // Active, unknown and past revision 1: revived (or never cached), so dependent reads may lag.
    if (row.lifecycle === "active" && !old && row.revision > 1) steady = false;
    merged.set(row.id, row);
  }
  const rows = [...merged.values()].filter((r) => r.lifecycle === "active");
  const entry: Cached<T> = { v: 1, revision: result.revision, rows };
  try {
    store?.set(key, JSON.stringify(entry));
  } catch {
    /* an unwritable cache only costs a full read next time */
  }
  return { rows, steady };
}
