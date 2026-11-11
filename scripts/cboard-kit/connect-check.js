/* global process, console */
// SessionStart hook: checks that this repository can reach its cboard graph (token present and
// accepted, configured project visible). Never starts anything and never prints the token.
// Prints `cboard graph: CONNECTED …` or a fix hint on stderr; exits 1 when not connected.
import { McpError, mcpCall } from "./mcp.js";
import { ConfigError, isMain, locateRoot, readToken, resolveConfig, tokenFix } from "./config.js";

// The hosted service may need up to a minute to wake from idle.
const HOSTED_TIMEOUT_MS = 75_000;

/** @returns {Promise<{ code: number, message: string }>} */
export async function connectCheck(env, root, { fetchImpl, timeoutMs } = {}) {
  let config;
  try {
    config = resolveConfig(env, root, { required: true });
  } catch (error) {
    if (error instanceof ConfigError) return { code: 1, message: error.message };
    throw error;
  }
  const token = readToken(config, env);
  if (!token) return { code: 1, message: `token missing; ${tokenFix(config)}` };
  let projects;
  try {
    const listed = await mcpCall({
      api: config.api,
      token,
      name: "list_projects",
      timeoutMs: timeoutMs ?? (config.hosted ? HOSTED_TIMEOUT_MS : 5000),
      ...(fetchImpl ? { fetchImpl } : {}),
    });
    projects = Array.isArray(listed?.data) ? listed.data : [];
  } catch (error) {
    if (error instanceof McpError && error.kind === "unauthorized") {
      return { code: 1, message: `token rejected; ${tokenFix(config)}` };
    }
    return { code: 1, message: `graph unreachable (${config.api}); retry, or check the service` };
  }
  if (config.projectId && !projects.some((p) => p.id === config.projectId)) {
    return {
      code: 1,
      message: `connected to ${config.api}, but project ${config.projectId} is not visible to this token; ${tokenFix(config)}`,
    };
  }
  return { code: 0, message: `CONNECTED (${config.api}/mcp)` };
}

if (isMain(import.meta.url)) {
  const root = locateRoot(process.cwd(), import.meta.url);
  const result = await connectCheck(process.env, root);
  console.error(`cboard graph: ${result.message}`);
  process.exitCode = result.code;
}
