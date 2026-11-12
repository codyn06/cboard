import { createHash } from "node:crypto";
import { mkdirSync, readFileSync, renameSync, writeFileSync } from "node:fs";
import { homedir } from "node:os";
import { join } from "node:path";
import { GraphHttpError } from "./api.js";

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
      mkdirSync(dir, { recursive: true });
      const target = file(key);
      const tmp = `${target}.${String(process.pid)}.tmp`;
      writeFileSync(tmp, value, { mode: 0o600 });
      renameSync(tmp, target);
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
      Array.isArray(value.rows)
    )
      return value as Cached<T>;
  } catch {
    /* unparseable: read in full */
  }
  return undefined;
}

/**
 * Active heads for `key`. The stored copy is a mirror refreshed from the server by revision: only
 * rows written after the stored revision are fetched and merged (higher row revision wins).
 * Anything doubtful - no or invalid entry, a server that rejects `since`, a server revision
 * behind the stored one - reads everything again.
 */
export async function readHeads<T extends { id: string; revision: number; lifecycle: string }>(
  store: HeadStore | undefined,
  key: string,
  fetch: (since?: number) => Promise<{ rows: T[]; revision: number }>,
): Promise<T[]> {
  const cached = parse<T>(store?.get(key));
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
      if (!(error instanceof GraphHttpError && error.status === 400)) throw error;
    }
  }
  result ??= await fetch();
  for (const row of result.rows) {
    const old = merged.get(row.id);
    if (!old || row.revision >= old.revision) merged.set(row.id, row);
  }
  const rows = [...merged.values()].filter((r) => r.lifecycle === "active");
  const entry: Cached<T> = { v: 1, revision: result.revision, rows };
  try {
    store?.set(key, JSON.stringify(entry));
  } catch {
    /* an unwritable cache only costs a full read next time */
  }
  return rows;
}
