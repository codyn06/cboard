#!/usr/bin/env node
import { execFileSync } from "node:child_process";
import { mkdir, writeFile, rename } from "node:fs/promises";
import { dirname, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { ContextApi, reconcile } from "./api.js";
import { extract } from "./extract.js";
export function options(argv: string[]) {
  const result: Record<string, string> = {};
  for (let i = 0; i < argv.length; i += 2) {
    const name = argv[i]?.replace(/^--/, "");
    const value = argv[i + 1];
    if (
      !name ||
      !["project", "repo", "server", "token-env", "state"].includes(name) ||
      !value ||
      value.startsWith("--")
    )
      throw new Error(
        "Invalid arguments; use --project UUID --repo PATH --server URL --token-env ENV_NAME [--state PATH]",
      );
    result[name] = value;
  }
  if (!result.project || !result.repo) throw new Error("--project and --repo are required");
  return result;
}
export async function sync(argv: string[]) {
  const args = options(argv);
  const root = resolve(args.repo ?? "");
  const token = process.env[args["token-env"] ?? "CBOARD_PAT"];
  if (!token)
    throw new Error("PAT environment variable is empty (requires graph:read and graph:context)");
  const api = new ContextApi(args.server ?? "http://127.0.0.1:5394", args.project ?? "", token);
  const snapshot = await extract(root);
  const result = await reconcile(api, snapshot, snapshot.namespace);
  const state = args.state
    ? resolve(args.state)
    : execFileSync(
        "git",
        ["rev-parse", "--path-format=absolute", "--git-path", "cboard-context.json"],
        { cwd: root, encoding: "utf8" },
      ).trim();
  await mkdir(dirname(state), { recursive: true });
  const temporary = `${state}.${String(process.pid)}.tmp`;
  await writeFile(
    temporary,
    JSON.stringify({
      project: args.project,
      repo: snapshot.repo,
      commit: snapshot.commit,
      digest: result.digest,
    }),
  );
  await rename(temporary, state);
  console.log(
    JSON.stringify({
      commit: snapshot.commit,
      nodes: snapshot.nodes.length,
      edges: snapshot.edges.length,
      contributions: result.contributions,
    }),
  );
}
if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  if (process.argv[2] !== "sync") {
    console.error(
      "Usage: cboard-context sync --project UUID --repo PATH --server URL --token-env CBOARD_PAT",
    );
    process.exitCode = 1;
  } else
    await sync(process.argv.slice(3)).catch((error: unknown) => {
      console.error((error as Error).message);
      process.exitCode = 1;
    });
}
