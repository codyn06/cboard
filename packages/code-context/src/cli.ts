#!/usr/bin/env node
import { execFileSync } from "node:child_process";
import { existsSync, readFileSync } from "node:fs";
import { mkdir, writeFile, rename } from "node:fs/promises";
import { dirname, isAbsolute, resolve } from "node:path";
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
        "Invalid arguments; use --repo PATH [--project UUID --server URL --token-env ENV_NAME --state PATH] (project, server and token come from .cboard.json when omitted)",
      );
    result[name] = value;
  }
  if (!result.repo) throw new Error("--repo is required");
  return result;
}

interface RepoConfig {
  server?: string;
  projectId?: string;
  tokenFile?: string;
  tokenEnv?: string;
}

/** The repository's .cboard.json (written by cboard-connect), or {} when absent. */
export function repoConfig(root: string): RepoConfig {
  const file = resolve(root, ".cboard.json");
  if (!existsSync(file)) return {};
  let parsed: unknown;
  try {
    parsed = JSON.parse(readFileSync(file, "utf8"));
  } catch {
    throw new Error(".cboard.json is not valid JSON");
  }
  if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) return {};
  const text = (key: string) => {
    const value = (parsed as Record<string, unknown>)[key];
    return typeof value === "string" && value.trim() ? value.trim() : undefined;
  };
  const config: RepoConfig = {};
  for (const key of ["server", "projectId", "tokenFile", "tokenEnv"] as const) {
    const value = text(key);
    if (value) config[key] = value;
  }
  return config;
}

/** Explicit flags win over environment, which wins over .cboard.json. The token is never logged. */
export function resolveSync(args: Record<string, string>, root: string) {
  const config = repoConfig(root);
  const project = args.project ?? process.env.CBOARD_PROJECT_ID ?? config.projectId;
  if (!project)
    throw new Error("--project is required (or run cboard-connect so .cboard.json names it)");
  const tokenEnv = args["token-env"] ?? config.tokenEnv ?? "CBOARD_PAT";
  let token = process.env[tokenEnv]?.trim();
  if (!token && !args["token-env"] && config.tokenFile) {
    const file = isAbsolute(config.tokenFile) ? config.tokenFile : resolve(root, config.tokenFile);
    if (existsSync(file)) token = readFileSync(file, "utf8").trim();
  }
  if (!token)
    throw new Error(
      `PAT is empty: set ${tokenEnv} or save it to ${config.tokenFile ?? "the token file"} (requires graph:read and graph:context)`,
    );
  const server =
    args.server ?? process.env.CBOARD_GRAPH_URL?.trim() ?? config.server ?? "http://127.0.0.1:5394";
  return { project, token, server };
}
export async function sync(argv: string[]) {
  const args = options(argv);
  const root = resolve(args.repo ?? "");
  const { project, token, server } = resolveSync(args, root);
  const api = new ContextApi(server, project, token);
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
      project,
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
      "Usage: cboard-context sync --repo PATH [--project UUID --server URL --token-env CBOARD_PAT]",
    );
    process.exitCode = 1;
  } else
    await sync(process.argv.slice(3)).catch((error: unknown) => {
      console.error((error as Error).message);
      process.exitCode = 1;
    });
}
