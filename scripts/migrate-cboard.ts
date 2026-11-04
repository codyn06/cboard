import { execFileSync } from "node:child_process";
// One-off reviewed Phase A document migration. No prototype application imports.
import { readdir } from "node:fs/promises";
import { resolve, join } from "node:path";
import { pathToFileURL } from "node:url";
import { ContextApi, reconcile } from "@cboard/code-context";
import { repository } from "@cboard/code-context";
import { options } from "@cboard/code-context";
import { parseDocs, type DocFile } from "@cboard/code-context";
import type { Location, Snapshot } from "@cboard/code-context";

export function migration(files: DocFile[], identity: ReturnType<typeof repository>): Snapshot {
  const parsed = parseDocs(files);
  const { repo, commit } = identity;
  const namespace = `docs:${identity.namespace.slice(5)}`;
  const provenance = (path: string, startLine: number, endLine = startLine): Location[] => [
    { kind: "repo", repo, commit, path, startLine, endLine },
  ];
  const nodes: Snapshot["nodes"] = parsed.nodes.map((n) => ({
    clientKey: n.key,
    namespace,
    type: n.key.includes("#AT-") ? "acceptance_criterion" : n.type,
    title: n.title,
    body: n.body,
    ...(n.status ? { status: n.status } : {}),
    properties: {},
    provenance: provenance(n.path, n.startLine, n.endLine),
    derivation: "extracted",
  }));
  const edges: Snapshot["edges"] = parsed.edges.map((e) => {
    const acceptance = e.type === "references" && e.to.includes("#AT-");
    const fromDecision = Number(/#D-(\d+)$/.exec(e.from)?.[1]);
    const toDecision = Number(/#D-(\d+)$/.exec(e.to)?.[1]);
    const scope =
      fromDecision === 22 && toDecision === 19
        ? "AI board sources"
        : fromDecision === 14 && toDecision === 10
          ? "graph contributions"
          : fromDecision === 16 && [6, 10].includes(toDecision)
            ? "generated documents"
            : fromDecision === 20 && [7, 9].includes(toDecision)
              ? "agent-created element control"
              : undefined;
    const amendment = scope !== undefined && ["qualifies", "supersedes"].includes(e.type);
    return {
      type: amendment ? "amends" : acceptance ? "tests" : e.type,
      from: acceptance ? e.to : e.from,
      to: acceptance ? e.from : e.to,
      properties: amendment
        ? {
            scope,
            rationale: `D-${String(fromDecision)} changes only this part of D-${String(toDecision)}; unaffected rules remain in force. See the linked decision's owner answer.`,
          }
        : {},
      provenance: provenance(e.path, e.line),
      derivation: "extracted",
    };
  });
  return { nodes, edges };
}
export async function migrate(argv: string[]) {
  const args = options(argv),
    root = resolve(args.repo ?? "");
  const token = process.env[args["token-env"] ?? "CBOARD_PAT"];
  if (!token) throw new Error("PAT environment variable is empty");
  const paths = [
    "docs/product-definition.md",
    "docs/decisions/product-redefinition-2026-11-02.md",
    "docs/plans/local-milestone.md",
    "docs/invariants.md",
    ...(await readdir(join(root, "docs/research")))
      .filter((p) => p.endsWith(".md"))
      .sort()
      .map((p) => `docs/research/${p}`),
  ];
  const files = paths.map((path) => ({
    path,
    text: execFileSync("git", ["show", `HEAD:${path}`], {
      cwd: root,
      encoding: "utf8",
      maxBuffer: 10000000,
    }),
  }));
  const identity = repository(root);
  const snapshot = migration(files, identity);
  console.log(
    JSON.stringify(
      await reconcile(
        new ContextApi(args.server ?? "http://127.0.0.1:5394", args.project ?? "", token),
        snapshot,
        `docs:${identity.namespace.slice(5)}`,
        false,
      ),
    ),
  );
}
if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href)
  await migrate(process.argv.slice(2)).catch((error: unknown) => {
    console.error((error as Error).message);
    process.exitCode = 1;
  });
