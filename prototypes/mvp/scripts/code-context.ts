// Scan a directory of .ts/.tsx files and submit repository/file/symbol nodes plus contains/imports edges
// as project_context contributions.
//   npx tsx scripts/code-context.ts --project proj_field --token cbp_dev_private_dana --dir ../.. [--server http://127.0.0.1:5400]
import { readdirSync, readFileSync, statSync } from "node:fs";
import { basename, dirname, join, relative, resolve } from "node:path";
import type { ContributionEdgeInput, ContributionInput, ContributionNodeInput, ContributionReceipt } from "../shared/types";

const args = new Map<string, string>();
for (let i = 2; i < process.argv.length; i += 2) args.set((process.argv[i] ?? "").replace(/^--/, ""), process.argv[i + 1] ?? "");
const project = args.get("project");
const token = args.get("token");
const dir = args.get("dir");
const server = args.get("server") ?? "http://127.0.0.1:5400";
if (!project || !token || !dir) {
  console.error("usage: tsx scripts/code-context.ts --project <id> --token <pat> --dir <path> [--server url]");
  process.exit(2);
}
const root = resolve(dir);
const projectId: string = project;
const bearer: string = token;
const SKIP = new Set(["node_modules", "dist", ".git", ".claude", "data"]);
const MAX_ITEMS = 200;

function walk(d: string, out: string[] = []): string[] {
  for (const name of readdirSync(d)) {
    if (SKIP.has(name)) continue;
    const p = join(d, name);
    if (statSync(p).isDirectory()) walk(p, out);
    else if (/\.tsx?$/.test(name) && !name.endsWith(".d.ts")) out.push(p);
  }
  return out;
}

const files = walk(root);
const repoRef = "repo";
const nodes: ContributionNodeInput[] = [
  { ref: repoRef, clientKey: `repo:${basename(root)}`, type: "repository", title: basename(root), provenance: [{ kind: "repo", ref: "." }], derivation: "extracted" },
];
const edges: ContributionEdgeInput[] = [];
const fileRefs = new Map<string, string>(); // relative path (no ext) -> ref

files.forEach((f, i) => {
  const rel = relative(root, f).replace(/\\/g, "/");
  const ref = `f${String(i)}`;
  fileRefs.set(rel.replace(/\.tsx?$/, ""), ref);
  nodes.push({ ref, clientKey: `file:${rel}`, type: "file", title: rel, provenance: [{ kind: "repo", ref: rel }], derivation: "extracted" });
  edges.push({ type: "contains", from: repoRef, to: ref });
});

const EXPORT_RE = /^export\s+(?:default\s+)?(?:async\s+)?(function|class|const|interface|type|enum)\s+([A-Za-z_$][\w$]*)/;
const IMPORT_RE = /(?:import|export)\s[^'"]*?from\s+['"](\.[^'"]+)['"]/g;
let symCount = 0;
for (const f of files) {
  const rel = relative(root, f).replace(/\\/g, "/");
  const fileRef = fileRefs.get(rel.replace(/\.tsx?$/, ""));
  if (!fileRef) continue;
  const text = readFileSync(f, "utf8");
  text.split("\n").forEach((line, ln) => {
    const m = EXPORT_RE.exec(line);
    if (!m) return;
    const ref = `s${String(symCount++)}`;
    nodes.push({
      ref,
      clientKey: `symbol:${rel}#${m[2] ?? ""}`,
      type: "symbol",
      title: `${m[2] ?? ""} (${m[1] ?? ""})`,
      provenance: [{ kind: "repo", ref: rel, detail: `line ${String(ln + 1)}` }],
      derivation: "extracted",
    });
    edges.push({ type: "contains", from: fileRef, to: ref });
  });
  for (const m of text.matchAll(IMPORT_RE)) {
    const target = resolve(dirname(f), m[1] ?? "");
    const key = relative(root, target).replace(/\\/g, "/").replace(/\.(tsx?|js)$/, "").replace(/\/index$/, "");
    const to = fileRefs.get(key) ?? fileRefs.get(`${key}/index`);
    if (to && to !== fileRef) edges.push({ type: "imports", from: fileRef, to, provenance: [{ kind: "repo", ref: rel }] });
  }
}

// Chunk: nodes first (<=200 items per call, edges to refs in other chunks are not possible, so each chunk
// carries only edges whose endpoints are in the same chunk; cross-chunk edges are sent as a second pass
// by node id, resolved from the receipts).
async function post(body: ContributionInput): Promise<ContributionReceipt> {
  const res = await fetch(`${server}/api/projects/${projectId}/contributions`, {
    method: "POST",
    headers: { authorization: `Bearer ${bearer}`, "content-type": "application/json" },
    body: JSON.stringify(body),
  });
  const json = (await res.json()) as ContributionReceipt | { error: { code: string; message: string } };
  if ("error" in json) throw new Error(`${String(res.status)} ${json.error.code}: ${json.error.message}`);
  return json;
}

const idOf = new Map<string, string>(); // ref -> node id
let applied = 0;
let already = 0;
let returned = 0;
for (let i = 0; i < nodes.length; i += MAX_ITEMS) {
  const chunk = nodes.slice(i, i + MAX_ITEMS);
  const receipt = await post({ summary: `code-context nodes ${String(i)}-${String(i + chunk.length)}`, nodes: chunk });
  if (receipt.status === "applied") {
    applied += chunk.length;
    for (const [ref, id] of Object.entries(receipt.createdNodeIds)) idOf.set(ref, id);
  } else {
    const dup = receipt.conflicts?.filter((c) => c.code === "DUPLICATE_ENTITY") ?? [];
    const other = (receipt.conflicts?.length ?? 0) - dup.length;
    if (dup.length > 0) {
      already += chunk.length;
      console.log(`chunk at ${String(i)}: already present (${String(dup.length)} DUPLICATE_ENTITY); nothing applied. Re-run on a fresh project to import.`);
    }
    if (other > 0) {
      returned++;
      console.log(`chunk at ${String(i)}: returned with other conflicts: ${JSON.stringify(receipt.conflicts?.filter((c) => c.code !== "DUPLICATE_ENTITY").slice(0, 3))}`);
    }
  }
}
let edgesApplied = 0;
const resolvable = edges.filter((e) => idOf.has(e.from) && idOf.has(e.to));
for (let i = 0; i < resolvable.length; i += MAX_ITEMS) {
  const chunk = resolvable.slice(i, i + MAX_ITEMS).map((e) => ({ ...e, from: idOf.get(e.from) ?? e.from, to: idOf.get(e.to) ?? e.to }));
  const receipt = await post({ summary: `code-context edges ${String(i)}-${String(i + chunk.length)}`, edges: chunk });
  if (receipt.status === "applied") edgesApplied += chunk.length;
  else returned++;
}
console.log(`files ${String(files.length)}, nodes applied ${String(applied)}, already present ${String(already)}, edges applied ${String(edgesApplied)}, returned chunks ${String(returned)}`);
