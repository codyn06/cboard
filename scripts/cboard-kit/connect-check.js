/* global process, console */
// SessionStart hook: checks that this repository can reach its cboard graph (token present and
// accepted, configured project visible). Never starts anything and never prints the token.
// Prints `cboard graph: CONNECTED …` or a fix hint on stderr; exits 1 when not connected.
import { LOGIN_COMMAND, McpError, describeWhoami, fetchWhoami, mcpCall } from "./mcp.js";
import { retryWake } from "./wait.js";
import { checkReference } from "./references.js";
import {
  ConfigError,
  isGitRepo,
  isMain,
  locateRoot,
  readToken,
  resolveConfig,
  tokenFix,
} from "./config.js";

// The hosted service may need up to a minute to wake from idle; retry with backoff within this
// budget (the hook timeout is 120 s).
const HOSTED_WAKE_MS = 90_000;

const RESEARCH_ONLY =
  "research-only mode (no repository here; code sync and docs sync are not used)";

/** @returns {Promise<{ code: number, message: string }>} */
export async function connectCheck(env, root, { fetchImpl, timeoutMs, wake } = {}) {
  let config;
  try {
    config = resolveConfig(env, root, { required: true });
  } catch (error) {
    if (error instanceof ConfigError) return { code: 1, message: error.message };
    throw error;
  }
  const checked = await checkMain(config, env, { fetchImpl, timeoutMs, wake });
  const main =
    checked.code === 0 && !isGitRepo(root)
      ? { ...checked, message: `${checked.message}; ${RESEARCH_ONLY}` }
      : checked;
  if (!config.references.length) return main;
  const refs = await Promise.all(
    config.references.map((ref) =>
      checkReference(config, ref, { ...(fetchImpl ? { fetchImpl } : {}), timeoutMs }),
    ),
  );
  return {
    code: main.code || (refs.some((r) => !r.ok) ? 1 : 0),
    message: [main.message, ...refs.map((r) => r.message)].join("\n"),
  };
}

async function checkMain(config, env, { fetchImpl, timeoutMs, wake }) {
  const token = readToken(config, env);
  if (!token) return { code: 1, message: `token missing; ${tokenFix(config)}` };
  let projects;
  const budgetMs = wake?.budgetMs ?? (config.hosted ? HOSTED_WAKE_MS : 0);
  try {
    const listed = await retryWake(
      (attemptMs) =>
        mcpCall({
          api: config.api,
          token,
          name: "list_projects",
          timeoutMs: timeoutMs ?? (budgetMs ? attemptMs : 5000),
          ...(fetchImpl ? { fetchImpl } : {}),
        }),
      { ...wake, budgetMs },
    );
    projects = Array.isArray(listed?.data) ? listed.data : [];
  } catch (error) {
    if (error instanceof McpError && error.kind === "unauthorized") {
      return {
        code: 1,
        message: `token rejected (expired or revoked); log in again: ${LOGIN_COMMAND}, or ${tokenFix(config)}`,
      };
    }
    return {
      code: 1,
      message:
        budgetMs > 0
          ? `hosted service did not wake within ${String(Math.round(budgetMs / 1000))} s (${config.api}); retry in a minute, or check the service`
          : `graph unreachable (${config.api}); retry, or check the service`,
    };
  }
  if (config.projectId && !projects.some((p) => p.id === config.projectId)) {
    return {
      code: 1,
      message: `connected to ${config.api}, but project ${config.projectId} is not visible to this token: project not found or deleted; ${tokenFix(config)}`,
    };
  }
  // Optional: an older server lacks whoami; any failure keeps the plain message. One short try only.
  const me = await fetchWhoami(() =>
    mcpCall({
      api: config.api,
      token,
      name: "whoami",
      timeoutMs: timeoutMs ?? 5000,
      ...(fetchImpl ? { fetchImpl } : {}),
    }),
  );
  const info = me ? describeWhoami(me) : null;
  const archived = projects.some((p) => p.id === config.projectId && p.archived === true);
  const head = archived
    ? "CONNECTED (archived, read-only)"
    : info?.readOnly
      ? "CONNECTED (read-only): you can query, not contribute"
      : "CONNECTED";
  const tail = info?.warning ? `; ${info.warning}` : "";
  return { code: 0, message: `${head} (${config.api}/mcp)${tail}` };
}

if (isMain(import.meta.url)) {
  const root = locateRoot(process.cwd(), import.meta.url);
  const result = await connectCheck(process.env, root);
  console.error(`cboard graph: ${result.message}`);
  process.exitCode = result.code;
}
