/* global process, console */
// Throwaway: dumps the JS code-context snapshot as the golden fixture for the Rust port.
// Usage: node scripts/golden-dump.mjs <repo> <out.json>
import { writeFileSync } from "node:fs";
import { codeConfig, extract } from "../packages/code-context/dist/extract.js";
const [repo, out] = process.argv.slice(2);
const snap = await extract(repo, [], codeConfig(repo));
const sortKeys = (v) =>
  Array.isArray(v)
    ? v.map(sortKeys)
    : v && typeof v === "object"
      ? Object.fromEntries(
          Object.entries(v)
            .sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))
            .map(([k, x]) => [k, sortKeys(x)]),
        )
      : v;
const nodes = snap.nodes.map(sortKeys).sort((a, b) => (a.clientKey < b.clientKey ? -1 : 1));
const ek = (e) => JSON.stringify([e.type, e.from, e.to, e.provenance]);
const edges = snap.edges.map(sortKeys).sort((a, b) => (ek(a) < ek(b) ? -1 : ek(a) > ek(b) ? 1 : 0));
writeFileSync(
  out,
  JSON.stringify(
    sortKeys({
      generator: "node scripts/golden-dump.mjs . <out> (packages/code-context dist, tsc -b)",
      commit: snap.commit,
      repo: snap.repo,
      namespace: snap.namespace,
      summary: snap.summary,
      nodes,
      edges,
    }),
  ),
);
console.log(nodes.length, edges.length, JSON.stringify(snap.summary.files));
