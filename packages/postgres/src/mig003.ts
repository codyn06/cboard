import {
  analyzeLocatorUrl,
  type IdentityField,
  normalizeIdentity,
  type IdentityScheme,
  type Mig003Claimant,
  type Mig003Issue,
  type Mig003Report,
  type Uuid,
} from "@cboard/contracts";
import type pg from "pg";

const MAX_ISSUES = 100;

interface HeadRow {
  workspace_id: Uuid;
  source_id: Uuid;
  locator: unknown;
  identifiers: unknown;
  revision: number;
}

const isRecord = (v: unknown): v is Record<string, unknown> =>
  typeof v === "object" && v !== null && !Array.isArray(v);

/** URL userinfo is a credential; reports and CLI output show `***@` instead (SQL mirrors this). */
const redact = (raw: string): string =>
  raw.replace(/^([ \t\r\n\f\v]*https?:\/\/)[^/?#]*@/i, "$1***@");

/** Code point order, equal to PostgreSQL's COLLATE "C" on UTF-8. */
function compare(a: string, b: string): number {
  const x = Array.from(a);
  const y = Array.from(b);
  for (let i = 0; i < Math.min(x.length, y.length); i++) {
    const d = (x[i]?.codePointAt(0) ?? 0) - (y[i]?.codePointAt(0) ?? 0);
    if (d !== 0) return d;
  }
  return x.length - y.length;
}

/**
 * Pure derivation of migration 003's report from HEAD source rows. Mirrors the backfill in
 * 003_source_identities.sql; MIG003_preflight_matches_migration keeps the two equal.
 */
export function buildMig003Report(rows: readonly HeadRow[]): Mig003Report {
  const invalid = new Map<string, Mig003Issue & { kind: "invalid" }>();
  const owners = new Map<
    string,
    { issue: Mig003Issue & { kind: "ambiguous" }; claimants: Map<string, Mig003Claimant> }
  >();
  const claim = (
    workspace_id: Uuid,
    scheme: IdentityScheme,
    value: string,
    claimant: Mig003Claimant,
  ) => {
    const key = JSON.stringify([workspace_id, scheme, value]);
    const entry = owners.get(key) ?? {
      issue: {
        kind: "ambiguous" as const,
        workspace_id,
        scheme,
        normalized: value,
        claimants: [],
      },
      claimants: new Map<string, Mig003Claimant>(),
    };
    entry.claimants.set(
      JSON.stringify([claimant.source_id, claimant.field, claimant.raw]),
      claimant,
    );
    owners.set(key, entry);
  };
  for (const row of rows) {
    const reject = (scheme: IdentityScheme, field: IdentityField, raw: string) => {
      const key = JSON.stringify([row.workspace_id, scheme, raw, field, row.source_id]);
      invalid.set(key, {
        kind: "invalid",
        workspace_id: row.workspace_id,
        scheme,
        field,
        raw,
        source_id: row.source_id,
      });
    };
    const ids = isRecord(row.identifiers) ? row.identifiers : {};
    for (const scheme of ["doi", "arxiv"] as const) {
      const orig = ids[scheme];
      if (typeof orig !== "string") continue;
      const raw = redact(orig);
      const value = normalizeIdentity(scheme, orig);
      if (value === null) reject(scheme, `identifiers.${scheme}`, raw);
      else {
        const field: IdentityField = `identifiers.${scheme}`;
        claim(row.workspace_id, scheme, value, {
          source_id: row.source_id,
          revision: row.revision,
          field,
          raw,
        });
      }
    }
    const loc = isRecord(row.locator) ? row.locator : {};
    if (loc["kind"] === "url" && typeof loc["value"] === "string") {
      const found = analyzeLocatorUrl(loc["value"]);
      for (const { scheme, value, field } of found.valid) {
        claim(row.workspace_id, scheme, value, {
          source_id: row.source_id,
          revision: row.revision,
          field,
          raw: redact(loc["value"]),
        });
      }
      for (const { scheme, field, raw } of found.invalid) reject(scheme, field, redact(raw));
    }
  }
  const ambiguous: Mig003Issue[] = [];
  for (const { issue, claimants } of owners.values()) {
    const list = [...claimants.values()].sort(
      (a, b) =>
        compare(a.source_id, b.source_id) || compare(a.field, b.field) || compare(a.raw, b.raw),
    );
    if (new Set(list.map((c) => c.source_id)).size > 1)
      ambiguous.push({ ...issue, claimants: list });
  }
  const first = (i: Mig003Issue): string =>
    i.kind === "invalid" ? i.source_id : (i.claimants[0]?.source_id ?? "");
  const key = (i: Mig003Issue): string => (i.kind === "invalid" ? i.raw : i.normalized);
  const field = (i: Mig003Issue): string => (i.kind === "invalid" ? i.field : "");
  const all = [...ambiguous, ...invalid.values()].sort(
    (a, b) =>
      compare(a.workspace_id, b.workspace_id) ||
      compare(a.kind, b.kind) ||
      compare(a.scheme, b.scheme) ||
      compare(key(a), key(b)) ||
      compare(field(a), field(b)) ||
      compare(first(a), first(b)),
  );
  return {
    issue_count: all.length,
    issues: all.slice(0, MAX_ISSUES),
    truncated: all.length > MAX_ISSUES,
  };
}

/**
 * Read-only preflight for migration 003 on a database still at 002: runs in a READ ONLY
 * transaction, installs nothing and writes nothing.
 */
export async function preflightMig003(pool: pg.Pool): Promise<Mig003Report> {
  const client = await pool.connect();
  try {
    await client.query("BEGIN READ ONLY");
    const result = await client.query<HeadRow>(
      `SELECT s.workspace_id, s.id AS source_id, s.locator, s.identifiers, s.revision
         FROM source_heads h
         JOIN sources s ON s.workspace_id = h.workspace_id AND s.id = h.id
                       AND s.revision = h.revision`,
    );
    return buildMig003Report(result.rows);
  } finally {
    await client.query("ROLLBACK");
    client.release();
  }
}
