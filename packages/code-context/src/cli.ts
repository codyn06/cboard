#!/usr/bin/env node
import { execFileSync } from "node:child_process";
import { existsSync, readFileSync } from "node:fs";
import { mkdir, writeFile, rename } from "node:fs/promises";
import { dirname, isAbsolute, posix, relative, resolve, sep, win32 } from "node:path";
import { pathToFileURL } from "node:url";
import { ContextApi, reconcile } from "./api.js";
import { fileHeadStore } from "./cache.js";
import { codeConfig, extract } from "./extract.js";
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
        "Invalid arguments; use [--repo PATH (default: current directory)] [--project UUID --server URL --token-env ENV_NAME --state PATH] (project, server and token come from .cboard.json when omitted)",
      );
    result[name] = value;
  }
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

// Keep equal to the kit's constants; tests/unit/code-context-kit-parity.test.ts checks it until
// both share one module (#119).
export const DEFAULT_SERVER = "http://127.0.0.1:3847";
export const DEFAULT_TOKEN_ENV = "CBOARD_PAT";
const TOKEN_ENV = /^CBOARD_[A-Z0-9_]+$/;

const isLocalHost = (url: URL) => url.hostname === "127.0.0.1" || url.hostname === "localhost";

/**
 * A path from .cboard.json must be relative and stay inside the repository. Mirrors
 * validateRepoPath in scripts/cboard-kit/config.js: Windows and POSIX absolute forms and `..`
 * segments with either separator are refused on every platform.
 */
function insideRepo(root: string, path: string, key: string) {
  const rel = relative(root, resolve(root, path));
  if (
    isAbsolute(path) ||
    win32.isAbsolute(path) ||
    posix.isAbsolute(path) ||
    path.split(/[\\/]/).includes("..") ||
    rel === "" ||
    rel === ".." ||
    rel.startsWith(`..${sep}`) ||
    isAbsolute(rel)
  )
    throw new Error(`.cboard.json: ${key} must be a relative path inside the repository`);
  return resolve(root, path);
}

/**
 * Which server, project and token a sync uses. Explicit flags win over the environment, which
 * wins over .cboard.json. .cboard.json is tracked, so a cloned repository must not be able to
 * steer a token elsewhere: these rules mirror resolveConfig in scripts/cboard-kit/config.js
 * (keep them in step): tokenEnv must be CBOARD_*, tokenFile must stay inside the repository, a
 * non-default server named only by the file needs CBOARD_TRUSTED_SERVERS, non-local servers
 * must be https, and a local server never receives the hosted token file. The token is never logged.
 */
export function resolveSync(args: Record<string, string>, root: string) {
  const config = repoConfig(root);
  const project = args.project ?? process.env.CBOARD_PROJECT_ID ?? config.projectId;
  if (!project)
    throw new Error("--project is required (or run cboard-connect so .cboard.json names it)");
  const trusted = args.server ?? process.env.CBOARD_GRAPH_URL?.trim();
  const configured = trusted ?? config.server ?? DEFAULT_SERVER;
  let url: URL;
  try {
    url = new URL(configured);
  } catch {
    throw new Error(`server URL is not valid: ${configured}`);
  }
  const local = isLocalHost(url);
  if (!local && url.protocol !== "https:") throw new Error("the cboard server must use https");
  if (local && url.protocol !== "http:" && url.protocol !== "https:")
    throw new Error("the cboard server must use http or https");
  if (!local && !trusted) {
    const origins = [DEFAULT_SERVER, ...(process.env.CBOARD_TRUSTED_SERVERS ?? "").split(",")]
      .map((entry) => {
        try {
          return new URL(entry.trim()).origin;
        } catch {
          return "";
        }
      })
      .filter(Boolean);
    if (!origins.includes(url.origin))
      throw new Error(
        `.cboard.json names the server ${url.origin}, which is not the default cboard server; no token is sent there. If you trust it, set CBOARD_TRUSTED_SERVERS=${url.origin}`,
      );
  }
  const tokenEnv = args["token-env"] ?? config.tokenEnv ?? DEFAULT_TOKEN_ENV;
  if (!args["token-env"] && !TOKEN_ENV.test(tokenEnv))
    throw new Error(`.cboard.json: tokenEnv must match ${String(TOKEN_ENV)}`);
  const configuredFile = config.tokenFile ?? ".cboard/token";
  insideRepo(root, configuredFile, "tokenFile");
  const fileName = local ? ".local/cboard.pat" : configuredFile;
  // Same order as readToken in the kit (#91): a non-default tokenEnv variable, the repo token
  // file, then CBOARD_PAT. --token-env reads only its variable.
  let token = "";
  if (args["token-env"]) token = process.env[tokenEnv]?.trim() ?? "";
  else {
    if (tokenEnv !== DEFAULT_TOKEN_ENV) token = process.env[tokenEnv]?.trim() ?? "";
    const file = insideRepo(root, fileName, "tokenFile");
    if (!token && existsSync(file)) token = readFileSync(file, "utf8").trim();
    token ||= process.env[DEFAULT_TOKEN_ENV]?.trim() ?? "";
  }
  if (!token)
    throw new Error(
      `PAT is empty: set ${tokenEnv} or save it to ${fileName} (requires graph:read and graph:context)`,
    );
  return { project, token, server: configured };
}
export async function sync(argv: string[]) {
  const args = options(argv);
  const root = resolve(args.repo ?? process.cwd());
  const { project, token, server } = resolveSync(args, root);
  const api = new ContextApi(server, project, token, { heads: fileHeadStore() });
  const snapshot = await extract(root, [], codeConfig(root));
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
      summary: snapshot.summary,
    }),
  );
  const { summary } = snapshot;
  const count = (counts: Record<string, number>) =>
    Object.entries(counts)
      .filter(([, n]) => n > 0)
      .map(([name, n]) => `${name} ${String(n)}`)
      .join(", ") || "none";
  if (summary.dirty) console.error("uncommitted changes were not synced (HEAD was read)");
  console.error(
    `files by language: ${count(summary.files)}; symbols ${String(summary.symbols)}; edges ${String(summary.edges)}; skipped: ${count(summary.skipped)}; parse errors: ${summary.parseErrors.length ? summary.parseErrors.join(", ") : "none"}`,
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
