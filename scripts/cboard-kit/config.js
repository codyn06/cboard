/* global URL, process */
// Shared by the cboard kit scripts: finds `.cboard.json` and resolves which cboard graph,
// project and token a repository uses. Dependency-free (Node built-ins only).
//
// .cboard.json (tracked, never holds a token):
//   { "server": "https://…", "projectId": "<uuid>", "tokenFile": ".cboard/token",
//     "tokenEnv": "CBOARD_PAT" }
// Optional keys: "releaseBranch" (shows how far that branch lags main), "statusNodeFile" (a file
// holding the status node id to show) and "syncCommand" (how to run cboard-context).
// Environment overrides: CBOARD_GRAPH_URL (a 127.0.0.1/localhost URL selects the local dev graph),
// CBOARD_PROJECT_ID, and the token variable named by "tokenEnv" (default CBOARD_PAT).
import { existsSync, readFileSync } from "node:fs";
import { dirname, isAbsolute, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

export const CONFIG_FILE = ".cboard.json";
// The one place that names the hosted service; everything else reads `.cboard.json`.
export const DEFAULT_SERVER = "https://cboard-fij7.onrender.com";
export const DEFAULT_TOKEN_FILE = ".cboard/token";
export const DEFAULT_TOKEN_ENV = "CBOARD_PAT";
export const LOCAL_TOKEN_FILE = ".local/cboard.pat";
export const DEFAULT_SYNC_COMMAND = "npx cboard-context";

export class ConfigError extends Error {
  constructor(message) {
    super(message);
    this.name = "ConfigError";
  }
}

/** Nearest directory at or above `start` holding `.cboard.json`, or null. */
export function findRoot(start) {
  let dir = resolve(start);
  for (;;) {
    if (existsSync(join(dir, CONFIG_FILE))) return dir;
    const parent = dirname(dir);
    if (parent === dir) return null;
    dir = parent;
  }
}

/** Raw parsed `.cboard.json` of a repository root, or null when absent. */
export function readConfigFile(root) {
  const file = join(root, CONFIG_FILE);
  if (!existsSync(file)) return null;
  let parsed;
  try {
    parsed = JSON.parse(readFileSync(file, "utf8"));
  } catch {
    throw new ConfigError(`${file} is not valid JSON`);
  }
  if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) {
    throw new ConfigError(`${file} must be a JSON object`);
  }
  return parsed;
}

const str = (value) => (typeof value === "string" && value.trim() ? value.trim() : undefined);

/**
 * Resolves the graph target for a repository.
 * @param {Record<string, string | undefined>} env
 * @param {string} root repository root (the directory that holds `.cboard.json`)
 * @param {{ required?: boolean }} [options] `required`: throw when `.cboard.json` is missing
 */
export function resolveConfig(env, root, options = {}) {
  const file = readConfigFile(root);
  if (!file && options.required) {
    throw new ConfigError(
      `no ${CONFIG_FILE} in ${root}; run \`node <cboard-checkout>/scripts/cboard-connect.js --project <uuid>\` in this repository`,
    );
  }
  const configured = env.CBOARD_GRAPH_URL?.trim() || str(file?.server) || DEFAULT_SERVER;
  let url;
  try {
    url = new URL(configured);
  } catch {
    throw new ConfigError(`server URL is not valid: ${configured}`);
  }
  const local = url.hostname === "127.0.0.1" || url.hostname === "localhost";
  if (!local && url.protocol !== "https:")
    throw new ConfigError("the cboard server must use https");
  const tokenEnv = str(file?.tokenEnv) ?? DEFAULT_TOKEN_ENV;
  const tokenFile = local ? LOCAL_TOKEN_FILE : (str(file?.tokenFile) ?? DEFAULT_TOKEN_FILE);
  const statusNodeFile = str(file?.statusNodeFile);
  const abs = (path) => (isAbsolute(path) ? path : join(root, path));
  return {
    root,
    configured: file !== null,
    hosted: !local,
    api: local ? `http://127.0.0.1:${env.CBOARD_API_PORT ?? "5394"}` : url.origin,
    projectId: env.CBOARD_PROJECT_ID?.trim() || str(file?.projectId),
    tokenEnv,
    tokenFile: abs(tokenFile),
    tokenFileRel: tokenFile,
    releaseBranch: str(file?.releaseBranch),
    statusNodeFile: statusNodeFile ? abs(statusNodeFile) : undefined,
    syncCommand: str(file?.syncCommand) ?? DEFAULT_SYNC_COMMAND,
  };
}

/** The token: the configured environment variable, then CBOARD_PAT, then the token file. */
export function readToken(config, env) {
  const fromEnv = env[config.tokenEnv]?.trim() || env.CBOARD_PAT?.trim();
  if (fromEnv) return fromEnv;
  return existsSync(config.tokenFile) ? readFileSync(config.tokenFile, "utf8").trim() : "";
}

/** The repo root for a kit script: from the working directory, else from the kit's own location. */
export function locateRoot(cwd, importMetaUrl) {
  return findRoot(cwd) ?? findRoot(dirname(fileURLToPath(importMetaUrl))) ?? resolve(cwd);
}

/** True when the module is the entry script (not imported). */
export function isMain(importMetaUrl) {
  return Boolean(process.argv[1]) && resolve(process.argv[1]) === fileURLToPath(importMetaUrl);
}

/** How to get a token, for messages. */
export function tokenFix(config) {
  return (
    "create one in cboard (Agent tokens button in the project header, scopes graph:read, " +
    `graph:contribute, graph:context) and save it to ${config.tokenFileRel} (or set $${config.tokenEnv})`
  );
}
