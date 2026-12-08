/* global URL, process */
// Shared by the cboard kit scripts: finds `.cboard.json` and resolves which cboard graph,
// project and token a repository uses. Dependency-free (Node built-ins only).
//
// .cboard.json (tracked, never holds a token):
//   { "server": "https://…", "projectId": "<uuid>", "tokenFile": ".cboard/token",
//     "tokenEnv": "CBOARD_PAT" }
// Optional keys: "references" ([{ "name", "projectId", "tokenFile" }]: other projects read through their
// own graph:read token, see `connect --reference`), "goalNodeId" (the project goal requirement node, written by `connect --goal`), "releaseBranch" (shows how far that branch lags main), "statusNodeFile" (a file
// holding the status node id to show) and "syncCommand" (how to run the cboard command).
// Environment overrides: CBOARD_GRAPH_URL (a 127.0.0.1/localhost URL selects the local dev graph),
// CBOARD_PROJECT_ID, and the token variable named by "tokenEnv" (default CBOARD_PAT).
import { existsSync, readFileSync } from "node:fs";
import { dirname, isAbsolute, join, posix, relative, resolve, sep, win32 } from "node:path";
import { fileURLToPath } from "node:url";

export const CONFIG_FILE = ".cboard.json";
// The one place that names the default server; everything else reads `.cboard.json`.
export const DEFAULT_SERVER = "http://127.0.0.1:3847";
export const DEFAULT_TOKEN_FILE = ".cboard/token";
export const DEFAULT_TOKEN_ENV = "CBOARD_PAT";
export const LOCAL_TOKEN_FILE = ".local/cboard.pat";
export const DEFAULT_SYNC_COMMAND = "npx @codyn06/cboard";
export const REFERENCE_NAME = /^[a-z0-9][a-z0-9-]{0,30}$/;
const UUID_PATTERN = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
/** MCP server name and token file a reference name maps to. */
export const referenceServer = (name) => `cboard-ref-${name}`;
export const referenceTokenFile = (name) => `.cboard/ref-${name}.token`;

/** Old connect versions wrote a checkout path or `cboard-context` here; those no longer work. */
export const isStaleSyncCommand = (command) =>
  typeof command === "string" && /<cboard-checkout>|cboard-context/.test(command);

/** The default command pinned to a kit version, so the printed sync matches the installed kit. */
export const pinSyncCommand = (command, version) =>
  command === DEFAULT_SYNC_COMMAND && /^\d+\.\d+\.\d+/.test(String(version))
    ? `${DEFAULT_SYNC_COMMAND}@${String(version)}`
    : command;

export class ConfigError extends Error {
  constructor(message) {
    super(message);
    this.name = "ConfigError";
  }
}

export const TOKEN_ENV_PATTERN = /^CBOARD_[A-Z0-9_]+$/;

export function isLocalHost(url) {
  return url.hostname === "127.0.0.1" || url.hostname === "localhost";
}

/** A local server (http allowed) or an https one; no other scheme may carry a token. */
export function isLocalOrHttps(url) {
  return isLocalHost(url)
    ? url.protocol === "http:" || url.protocol === "https:"
    : url.protocol === "https:";
}

/** Servers the user trusted outside the repository: the default, CBOARD_TRUSTED_SERVERS, CBOARD_GRAPH_URL. */
export function isTrustedServer(origin, env) {
  const trusted = [
    DEFAULT_SERVER,
    env.CBOARD_GRAPH_URL ?? "",
    ...(env.CBOARD_TRUSTED_SERVERS ?? "").split(","),
  ];
  return trusted.some((entry) => {
    try {
      return entry.trim() !== "" && new URL(entry.trim()).origin === origin;
    } catch {
      return false;
    }
  });
}

/** Only CBOARD_* variables may be read as a token, so a config cannot name a secret like AWS_*. */
export function validateTokenEnv(name) {
  if (!TOKEN_ENV_PATTERN.test(name)) {
    throw new ConfigError(
      `${CONFIG_FILE}: tokenEnv must match ${String(TOKEN_ENV_PATTERN)} (got "${name}")`,
    );
  }
}

/**
 * A path from .cboard.json must be relative and stay inside the repository root. The file is
 * shared across machines, so Windows and POSIX absolute forms and `..` segments with either
 * separator are refused on every platform.
 */
export function validateRepoPath(root, path, key) {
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
  ) {
    throw new ConfigError(
      `${CONFIG_FILE}: ${key} must be a relative path inside the repository (got "${path}")`,
    );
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

/** True when `.git` (a directory, or a file in a worktree) exists at or above `start`: a repository, not a research-only folder. */
export function isGitRepo(start) {
  let dir = resolve(start);
  for (;;) {
    if (existsSync(join(dir, ".git"))) return true;
    const parent = dirname(dir);
    if (parent === dir) return false;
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
  // .cboard.json is tracked, so a cloned repository controls it: it must not be able to steer a
  // token to another host or make us read another file. Keep packages/code-context/src/cli.ts
  // (resolveSync) in step with these rules.
  const fromEnv = env.CBOARD_GRAPH_URL?.trim();
  const configured = fromEnv || str(file?.server) || DEFAULT_SERVER;
  let url;
  try {
    url = new URL(configured);
  } catch {
    throw new ConfigError(`server URL is not valid: ${configured}`);
  }
  if (!isLocalOrHttps(url)) throw new ConfigError("the cboard server must use https");
  const local = isLocalHost(url);
  if (!local && !fromEnv && !isTrustedServer(url.origin, env)) {
    throw new ConfigError(
      `${CONFIG_FILE} names the server ${url.origin}, which is not the default cboard server; ` +
        `no token is sent there. If you trust it, set CBOARD_TRUSTED_SERVERS=${url.origin}`,
    );
  }
  const tokenEnv = str(file?.tokenEnv) ?? DEFAULT_TOKEN_ENV;
  validateTokenEnv(tokenEnv);
  const configuredTokenFile = str(file?.tokenFile) ?? DEFAULT_TOKEN_FILE;
  validateRepoPath(root, configuredTokenFile, "tokenFile");
  const tokenFile = local ? LOCAL_TOKEN_FILE : configuredTokenFile;
  const statusNodeFile = str(file?.statusNodeFile);
  const syncCommand = str(file?.syncCommand);
  if (statusNodeFile) validateRepoPath(root, statusNodeFile, "statusNodeFile");
  const abs = (path) => join(root, path);
  // Reference projects: read-only access to other projects, each with its own token file (never the
  // main token, never $CBOARD_PAT).
  const rawRefs = file?.references ?? [];
  if (!Array.isArray(rawRefs)) throw new ConfigError(`${CONFIG_FILE}: references must be an array`);
  const references = rawRefs.map((raw) => {
    const name = str(raw?.name);
    const refProject = str(raw?.projectId);
    if (!name || !REFERENCE_NAME.test(name) || !refProject || !UUID_PATTERN.test(refProject)) {
      throw new ConfigError(
        `${CONFIG_FILE}: each reference needs a name (lowercase letters, digits, hyphens) and a project UUID`,
      );
    }
    const tokenFileRel = str(raw.tokenFile) ?? referenceTokenFile(name);
    validateRepoPath(root, tokenFileRel, `references.${name}.tokenFile`);
    return { name, projectId: refProject, tokenFile: abs(tokenFileRel), tokenFileRel };
  });
  return {
    root,
    configured: file !== null,
    hosted: !local,
    api: local && env.CBOARD_API_PORT ? `http://127.0.0.1:${env.CBOARD_API_PORT}` : url.origin,
    projectId: env.CBOARD_PROJECT_ID?.trim() || str(file?.projectId),
    tokenEnv,
    tokenFile: abs(tokenFile),
    tokenFileRel: tokenFile,
    releaseBranch: str(file?.releaseBranch),
    goalNodeId: str(file?.goalNodeId),
    references,
    statusNodeFile: statusNodeFile ? abs(statusNodeFile) : undefined,
    syncCommand:
      syncCommand && !isStaleSyncCommand(syncCommand) ? syncCommand : DEFAULT_SYNC_COMMAND,
  };
}

/**
 * The token, in order: a non-default `tokenEnv` variable, the repo token file (when non-empty),
 * then the global CBOARD_PAT. The repo file beats CBOARD_PAT so a user-wide PAT cannot shadow the
 * token of a connected repo.
 */
export function readToken(config, env) {
  if (config.tokenEnv !== DEFAULT_TOKEN_ENV) {
    const custom = env[config.tokenEnv]?.trim();
    if (custom) return custom;
  }
  const fromFile = existsSync(config.tokenFile)
    ? readFileSync(config.tokenFile, "utf8").trim()
    : "";
  return fromFile || env.CBOARD_PAT?.trim() || "";
}

/** A reference's token: its own file only, so a reference can never borrow the main (writable) token. */
export function readReferenceToken(reference) {
  return existsSync(reference.tokenFile) ? readFileSync(reference.tokenFile, "utf8").trim() : "";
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
    "create one in cboard (Agent tokens button in the project header; members choose graph:read, " +
    `graph:contribute, graph:context; viewers are read-only (graph:read only)) and save it to ${config.tokenFileRel} (it takes precedence over $${DEFAULT_TOKEN_ENV}` +
    (config.tokenEnv === DEFAULT_TOKEN_ENV ? ")" : `; $${config.tokenEnv} overrides the file)`)
  );
}
