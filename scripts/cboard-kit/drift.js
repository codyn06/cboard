/* global AbortSignal, fetch */
// Compares the kit version with the npm `latest` of @codyn06/cboard. Cached once a day in the
// kit directory; silent (returns undefined) on any failure.
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

export const REGISTRY_URL = "https://registry.npmjs.org/@codyn06%2fcboard/latest";
export const CACHE_FILE = "latest-version.json";
const DAY_MS = 24 * 60 * 60 * 1000;
const FETCH_TIMEOUT_MS = 1500;

const parse = (v) => (/^\d+\.\d+\.\d+/.exec(String(v))?.[0] ?? "").split(".").map(Number);

/** True when version `a` is older than `b` (plain major.minor.patch comparison). */
export function isOlder(a, b) {
  const x = parse(a);
  const y = parse(b);
  if (x.length !== 3 || y.length !== 3) return false;
  for (let i = 0; i < 3; i++) if (x[i] !== y[i]) return x[i] < y[i];
  return false;
}

/** The npm latest version, from today's cache or the registry; undefined on any failure. */
export async function latestVersion({ dir, fetchImpl = fetch, now = Date.now() }) {
  const file = join(dir, CACHE_FILE);
  try {
    const cached = JSON.parse(readFileSync(file, "utf8"));
    if (typeof cached.version === "string" && now - cached.checkedAt < DAY_MS)
      return cached.version;
  } catch {
    // No usable cache: ask the registry.
  }
  try {
    const res = await fetchImpl(REGISTRY_URL, { signal: AbortSignal.timeout(FETCH_TIMEOUT_MS) });
    if (!res.ok) return undefined;
    const version = (await res.json()).version;
    if (typeof version !== "string") return undefined;
    try {
      mkdirSync(dir, { recursive: true });
      writeFileSync(file, JSON.stringify({ version, checkedAt: now }));
    } catch {
      // Read-only kit directory: just no cache.
    }
    return version;
  } catch {
    return undefined;
  }
}

/** One line when the kit is older than npm latest; empty otherwise. */
export function driftLine(kit, latest) {
  return kit && latest && isOlder(kit, latest)
    ? `cboard kit ${kit} is behind npm latest ${latest}: run \`npx @codyn06/cboard@latest connect\` to update.`
    : "";
}
