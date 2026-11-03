// Scan a directory of .ts/.tsx files and submit repository/file/symbol nodes plus contains/imports edges
// as project_context contributions.
//   npx tsx scripts/code-context.ts --project proj_field --token cbp_dev_private_dana --dir ../.. [--server http://127.0.0.1:5400]
import { lstatSync, readdirSync, readFileSync } from "node:fs";
import { basename, dirname, join, relative, resolve } from "node:path";
import type {
  ContributionEdgeInput,
  ContributionInput,
  ContributionNodeInput,
  ContributionReceipt,
} from "../shared/types";

const args = new Map<string, string>();
for (let i = 2; i < process.argv.length; i += 2)
  args.set((process.argv[i] ?? "").replace(/^--/, ""), process.argv[i + 1] ?? "");
const project = args.get("project");
const token = args.get("token");
const dir = args.get("dir");
const server = args.get("server") ?? "http://127.0.0.1:5400";
if (!project || !token || !dir) {
  console.error(
    "usage: tsx scripts/code-context.ts --project <id> --token <pat> --dir <path> [--server url]",
  );
  process.exit(2);
}
const root = resolve(dir);
const projectId: string = project;
const bearer: string = token;
const SKIP = new Set(["node_modules", "dist", ".git", ".claude", "data"]);
const MAX_ITEMS = 200;

function walk(d: string, out: string[] = []): string[] {
  let names: string[];
  try {
    names = readdirSync(d);
  } catch {
    return out; // unreadable directory: skip
  }
  for (const name of names) {
    if (SKIP.has(name)) continue;
    const p = join(d, name);
    try {
      const st = lstatSync(p); // lstat: symlinks are skipped, never followed
      if (st.isSymbolicLink()) continue;
      if (st.isDirectory()) walk(p, out);
      else if (st.isFile() && /\.tsx?$/.test(name) && !name.endsWith(".d.ts")) out.push(p);
    } catch {
      /* unreadable entry: skip */
    }
  }
  return out;
}

const files = walk(root);
const repoRef = "repo";
const nodes: ContributionNodeInput[] = [
  {
    ref: repoRef,
    clientKey: `repo:${basename(root)}`,
    type: "repository",
    title: basename(root),
    provenance: [{ kind: "repo", ref: "." }],
    derivation: "extracted",
  },
];
const edges: ContributionEdgeInput[] = [];
const fileRefs = new Map<string, string>(); // relative path (no ext) -> ref

files.forEach((f, i) => {
  const rel = relative(root, f).replace(/\\/g, "/");
  const ref = `f${String(i)}`;
  fileRefs.set(rel.replace(/\.tsx?$/, ""), ref);
  nodes.push({
    ref,
    clientKey: `file:${rel}`,
    type: "file",
    title: rel,
    provenance: [{ kind: "repo", ref: rel }],
    derivation: "extracted",
  });
  edges.push({ type: "contains", from: repoRef, to: ref });
});

const EXPORT_RE =
  /^export\s+(?:default\s+)?(?:async\s+)?(function|class|const|interface|type|enum)\s+([A-Za-z_$][\w$]*)/;
const IMPORT_RE = /(?:import|export)\s[^'"]*?from\s+['"](\.[^'"]+)['"]/g;
let symCount = 0;
const seenSymbols = new Set<string>();
for (const f of files) {
  const rel = relative(root, f).replace(/\\/g, "/");
  const fileRef = fileRefs.get(rel.replace(/\.tsx?$/, ""));
  if (!fileRef) continue;
  let text: string;
  try {
    text = readFileSync(f, "utf8");
  } catch {
    continue; // unreadable file: skip
  }
  text.split("\n").forEach((line, ln) => {
    const m = EXPORT_RE.exec(line);
    if (!m) return;
    const symKey = `${rel}#${m[2] ?? ""}`;
    if (seenSymbols.has(symKey)) return; // overloads / repeated declarations
    seenSymbols.add(symKey);
    const ref = `s${String(symCount++)}`;
    nodes.push({
      ref,
      clientKey: `symbol:${rel}#${m[2] ?? ""}`,
      type: "symbol",
      title: `${m[2] ?? ""} (${m[1] ?? ""}) — ${rel}`,
      provenance: [{ kind: "repo", ref: rel, detail: `line ${String(ln + 1)}` }],
      derivation: "extracted",
    });
    edges.push({ type: "contains", from: fileRef, to: ref });
  });
  for (const m of text.matchAll(IMPORT_RE)) {
    const target = resolve(dirname(f), m[1] ?? "");
    const key = relative(root, target)
      .replace(/\\/g, "/")
      .replace(/\.(tsx?|js)$/, "")
      .replace(/\/index$/, "");
    const to = fileRefs.get(key) ?? fileRefs.get(`${key}/index`);
    if (to && to !== fileRef)
      edges.push({ type: "imports", from: fileRef, to, provenance: [{ kind: "repo", ref: rel }] });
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
  const json = (await res.json()) as
    ContributionReceipt | { error: { code: string; message: string } };
  if ("error" in json)
    throw new Error(`${String(res.status)} ${json.error.code}: ${json.error.message}`);
  return json;
}

const idOf = new Map<string, string>(); // ref -> node id
let applied = 0;
let already = 0;
let returned = 0;
for (let i = 0; i < nodes.length; i += MAX_ITEMS) {
  const chunk = nodes.slice(i, i + MAX_ITEMS);
  const receipt = await post({
    summary: `code-context nodes ${String(i)}-${String(i + chunk.length)}`,
    nodes: chunk,
  });
  if (receipt.status === "applied") {
    applied += chunk.length;
    for (const [ref, id] of Object.entries(receipt.createdNodeIds)) idOf.set(ref, id);
  } else {
    const conflicts = receipt.conflicts ?? [];
    const byCode = new Map<string, number>();
    for (const c of conflicts) byCode.set(c.code, (byCode.get(c.code) ?? 0) + 1);
    const summary = [...byCode].map(([code, n]) => `${code} x${String(n)}`).join(", ");
    const keys = new Set(chunk.map((n) => n.clientKey));
    // "Already present" only when every conflict is a DUPLICATE_ENTITY against an existing node with the same clientKey.
    const allPresent =
      conflicts.length > 0 &&
      conflicts.every(
        (c) =>
          c.code === "DUPLICATE_ENTITY" &&
          c.existing?.clientKey !== undefined &&
          keys.has(c.existing.clientKey),
      );
    if (allPresent) {
      already += chunk.length;
      console.log(
        `chunk at ${String(i)}: already present (${summary}); nothing applied. Re-run on a fresh project to import.`,
      );
    } else {
      returned++;
      console.log(
        `chunk at ${String(i)}: returned (${summary}); nothing applied. First conflicts: ${JSON.stringify(conflicts.slice(0, 3).map((c) => ({ code: c.code, path: c.path, message: c.message })))}`,
      );
    }
  }
}
let edgesApplied = 0;
const resolvable = edges.filter((e) => idOf.has(e.from) && idOf.has(e.to));
for (let i = 0; i < resolvable.length; i += MAX_ITEMS) {
  const chunk = resolvable
    .slice(i, i + MAX_ITEMS)
    .map((e) => ({ ...e, from: idOf.get(e.from) ?? e.from, to: idOf.get(e.to) ?? e.to }));
  const receipt = await post({
    summary: `code-context edges ${String(i)}-${String(i + chunk.length)}`,
    edges: chunk,
  });
  if (receipt.status === "applied") edgesApplied += chunk.length;
  else returned++;
}
console.log(
  `files ${String(files.length)}, nodes applied ${String(applied)}, already present ${String(already)}, edges applied ${String(edgesApplied)}, returned chunks ${String(returned)}`,
);
