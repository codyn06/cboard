// Agent client: import cboard's own docs into a cboard project's knowledge graph over MCP.
//   npx tsx scripts/import-docs.ts --project proj_cboard --token cbp_dev_cboard_dana --repo ../.. [--server http://127.0.0.1:5400]
// It talks only to the server's /mcp endpoint (tool submit_contribution) with a bearer token; it never
// imports server code or touches state. Parsing is deterministic (scripts/docs-parse.ts), no AI.
import { execFileSync } from "node:child_process";
import { readdirSync, readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { Client, StreamableHTTPClientTransport } from "@modelcontextprotocol/client";
import type {
  Conflict,
  ContributionEdgeInput,
  ContributionInput,
  ContributionNodeInput,
  ContributionReceipt,
  Provenance,
} from "../shared/types";
import { parseDocs, provenanceDetail, type DocFile, type ParsedNode } from "./docs-parse";

const MAX_ITEMS = 200; // server MAX_BATCH_ITEMS (nodes + edges + revisions per contribution)

const args = new Map<string, string>();
for (let i = 2; i < process.argv.length; i += 2)
  args.set((process.argv[i] ?? "").replace(/^--/, ""), process.argv[i + 1] ?? "");
const project = args.get("project");
const token = args.get("token");
const repo = args.get("repo");
const server = (args.get("server") ?? "http://127.0.0.1:5400").replace(/\/$/, "");
if (!project || !token || !repo) {
  console.error(
    "usage: tsx scripts/import-docs.ts --project <id> --token <pat> --repo <repo root> [--server url]",
  );
  process.exit(2);
}
const projectId: string = project;
const repoRoot = resolve(repo);
const commit = execFileSync("git", ["rev-parse", "HEAD"], {
  cwd: repoRoot,
  encoding: "utf8",
}).trim();

function readDoc(path: string): DocFile {
  return { path, text: readFileSync(join(repoRoot, path), "utf8") };
}
const paths = [
  "docs/product-definition.md",
  "docs/decisions/product-redefinition-2026-11-02.md",
  "docs/plans/local-milestone.md",
  ...readdirSync(join(repoRoot, "docs/research"))
    .filter((f) => f.endsWith(".md"))
    .sort()
    .map((f) => `docs/research/${f}`),
];
const parsed = parseDocs(paths.map(readDoc));

// Provenance: ContributionNodeInput.provenance entries are {kind, ref, detail?} only, so the line range and
// commit are encoded in the free-text `detail` of a kind "repo" entry whose ref is the file path.
const provenanceOf = (path: string, detail: string): Provenance[] => [
  { kind: "repo", ref: path, detail },
];
const toInput = (n: ParsedNode): ContributionNodeInput => ({
  ref: n.key,
  clientKey: n.key,
  type: n.type,
  title: n.title,
  body: n.body,
  ...(n.status ? { status: n.status } : {}),
  provenance: provenanceOf(n.path, provenanceDetail(n, commit)),
  derivation: "extracted",
});

// ---- MCP transport ----------------------------------------------------------------------------------

const client = new Client({ name: "cboard-import-docs", version: "0.0.0" });
await client.connect(
  new StreamableHTTPClientTransport(new URL(`${server}/mcp`), {
    requestInit: { headers: { authorization: `Bearer ${token}` } },
  }),
);

type Submitted = ContributionReceipt | { truncated: true };

async function submit(contribution: ContributionInput): Promise<Submitted> {
  const r = (await client.callTool({
    name: "submit_contribution",
    arguments: { project_id: projectId, contribution },
  })) as { content?: { type: string; text?: string }[]; isError?: boolean };
  const text = r.content?.[0]?.text ?? "";
  if (r.isError) throw new Error(`submit_contribution failed: ${text.slice(0, 300)}`);
  const json = JSON.parse(text) as ContributionReceipt & { truncated?: boolean };
  if (json.truncated) return { truncated: true };
  return json;
}

// ---- Counters -----------------------------------------------------------------------------------------

const stats = {
  nodesApplied: 0,
  nodesPresent: 0,
  nodesFailed: 0,
  edgesApplied: 0,
  edgesPresent: 0,
  edgesSkipped: 0,
  edgesFailed: 0,
  contributions: 0,
};
const otherConflicts = new Map<string, number>();
const examples: string[] = [];
const idOfKey = new Map<string, string>();

function noteConflicts(conflicts: Conflict[]): void {
  for (const c of conflicts) {
    otherConflicts.set(c.code, (otherConflicts.get(c.code) ?? 0) + 1);
    if (examples.length < 5) examples.push(`${c.code} ${c.path}: ${c.message}`);
  }
}

// ---- Nodes: chunked, each chunk atomic on the server --------------------------------------------------

async function sendNodes(chunk: ContributionNodeInput[], label: string): Promise<void> {
  if (chunk.length === 0) return;
  stats.contributions++;
  const r = await submit({ summary: `import-docs ${label} (${commit.slice(0, 8)})`, nodes: chunk });
  if ("truncated" in r) {
    // The MCP text result was too large (many DUPLICATE conflicts echo the existing nodes): halve and retry.
    if (chunk.length === 1) throw new Error("receipt too large for a single node");
    const mid = Math.ceil(chunk.length / 2);
    await sendNodes(chunk.slice(0, mid), `${label}a`);
    await sendNodes(chunk.slice(mid), `${label}b`);
    return;
  }
  if (r.status === "applied") {
    for (const n of chunk) {
      const id = r.createdNodeIds[n.ref ?? ""];
      if (id && n.clientKey) idOfKey.set(n.clientKey, id);
    }
    stats.nodesApplied += chunk.length;
    return;
  }
  const conflicts = r.conflicts ?? [];
  const present = new Set<number>();
  let others = false;
  for (const c of conflicts) {
    const idx = /^nodes\[(\d+)\]$/.exec(c.path)?.[1];
    const n = idx === undefined ? undefined : chunk[Number(idx)];
    if (
      c.code === "DUPLICATE_ENTITY" &&
      n?.clientKey !== undefined &&
      c.existing?.clientKey === n.clientKey
    ) {
      present.add(Number(idx));
      idOfKey.set(n.clientKey, c.existing.id);
    } else {
      others = true;
      noteConflicts([c]);
    }
  }
  if (others) {
    stats.nodesFailed += chunk.length;
    return;
  }
  // Every conflict is "same client key already present": count those, submit the rest (if any).
  stats.nodesPresent += present.size;
  await sendNodes(
    chunk.filter((_, i) => !present.has(i)),
    `${label}+`,
  );
}

// ---- Edges: sent by node id after all nodes are resolved -----------------------------------------------

async function sendEdges(chunk: ContributionEdgeInput[], label: string): Promise<void> {
  stats.contributions++;
  const r = await submit({
    summary: `import-docs edges ${label} (${commit.slice(0, 8)})`,
    edges: chunk,
  });
  if ("truncated" in r) throw new Error("edge receipt unexpectedly truncated");
  if (r.status === "applied") {
    stats.edgesApplied += r.createdEdgeIds.length;
    stats.edgesPresent += chunk.length - r.createdEdgeIds.length; // exact duplicates are skipped server-side
  } else {
    stats.edgesFailed += chunk.length;
    noteConflicts(r.conflicts ?? []);
  }
}

const inputs = parsed.nodes.map(toInput);
for (let i = 0; i < inputs.length; i += MAX_ITEMS)
  await sendNodes(inputs.slice(i, i + MAX_ITEMS), `nodes ${String(i)}`);

const edgeInputs: ContributionEdgeInput[] = [];
for (const e of parsed.edges) {
  const from = idOfKey.get(e.from);
  const to = idOfKey.get(e.to);
  if (!from || !to) {
    stats.edgesSkipped++;
    continue;
  }
  edgeInputs.push({
    type: e.type,
    from,
    to,
    provenance: provenanceOf(e.path, `line ${String(e.line)} @ ${commit}`),
  });
}
for (let i = 0; i < edgeInputs.length; i += MAX_ITEMS)
  await sendEdges(edgeInputs.slice(i, i + MAX_ITEMS), String(i));
await client.close();

// ---- Report ---------------------------------------------------------------------------------------------

const byType = new Map<string, number>();
for (const n of parsed.nodes) byType.set(n.type, (byType.get(n.type) ?? 0) + 1);
console.log(`commit ${commit}, server ${server}, project ${projectId}`);
console.log(
  `parsed ${String(parsed.nodes.length)} nodes (${[...byType].map(([t, n]) => `${t} ${String(n)}`).join(", ")}) and ${String(parsed.edges.length)} edges`,
);
console.log(
  `nodes: applied ${String(stats.nodesApplied)}, already present ${String(stats.nodesPresent)}, failed ${String(stats.nodesFailed)}`,
);
console.log(
  `edges: applied ${String(stats.edgesApplied)}, already present ${String(stats.edgesPresent)}, skipped (endpoint missing) ${String(stats.edgesSkipped)}, failed ${String(stats.edgesFailed)}`,
);
console.log(
  `other conflicts by code: ${otherConflicts.size ? [...otherConflicts].map(([c, n]) => `${c} x${String(n)}`).join(", ") : "none"}`,
);
for (const x of examples) console.log(`  e.g. ${x}`);
console.log(`submit_contribution calls: ${String(stats.contributions)}`);
console.log("\nRegistry / provenance mismatches (evidence for the write-up):");
for (const m of parsed.mismatches)
  console.log(`  - wanted ${m.wanted}, used ${m.used} (x${String(m.count)}): ${m.reason}`);
console.log(
  "  - provenance: ContributionNodeInput.provenance is {kind, ref, detail?} with no line-range or commit field; used kind 'repo', ref = file path, detail = 'lines a-b @ <commit sha>' (free text, not queryable)",
);
console.log(
  "  - provenance: the server appends a {kind:'contribution'} entry to every node; there is no per-node 'commit' attribute to supersede on a later sync",
);
console.log(
  "  - dedupe: duplicates are detected by (type, normalized title); clientKey is only consulted as an extra match, so every title had to be made unique by the client",
);
console.log(
  "  - edges: batch edge endpoints accept only a batch `ref` or an existing node id (not a clientKey), so edges were sent in a second pass using ids from receipts / DUPLICATE_ENTITY conflicts",
);
console.log(
  "  - reruns: nodes present with changed text are not updated (would need revisions with expectedRevision); the importer only adds",
);
for (const n of parsed.notes) console.log(`  - note: ${n}`);
if (stats.nodesFailed || stats.edgesFailed) process.exitCode = 1;
