/* global process, console */
// Claude Code `headersHelper` for the cboard MCP server (.mcp.json): prints the auth header JSON.
// Makes no network call (Claude Code waits on this helper and the hosted service may be asleep).
// Exits 1 with a fix hint on stderr when there is no token.
import {
  ConfigError,
  isMain,
  locateRoot,
  readReferenceToken,
  readToken,
  resolveConfig,
  tokenFix,
} from "./config.js";

/** @returns {{ code: number, stdout?: string, stderr?: string }} */
export function headersResult(env, cwd, importMetaUrl, referenceName) {
  try {
    const config = resolveConfig(env, locateRoot(cwd, importMetaUrl), { required: true });
    if (referenceName) {
      // A reference sends its own token only; it never falls back to the main token or $CBOARD_PAT.
      const reference = config.references.find((r) => r.name === referenceName);
      if (!reference) return { code: 1, stderr: `cboard: no reference named ${referenceName}` };
      const refToken = readReferenceToken(reference);
      if (!refToken) {
        return {
          code: 1,
          stderr: `cboard: no token for reference ${referenceName}; save a graph:read token to ${reference.tokenFileRel}`,
        };
      }
      return { code: 0, stdout: JSON.stringify({ Authorization: `Bearer ${refToken}` }) };
    }
    const token = readToken(config, env);
    if (!token) return { code: 1, stderr: `cboard: no token; ${tokenFix(config)}` };
    return { code: 0, stdout: JSON.stringify({ Authorization: `Bearer ${token}` }) };
  } catch (error) {
    if (error instanceof ConfigError) return { code: 1, stderr: `cboard: ${error.message}` };
    throw error;
  }
}

if (isMain(import.meta.url)) {
  const result = headersResult(process.env, process.cwd(), import.meta.url, process.argv[2]);
  if (result.stdout) console.log(result.stdout);
  if (result.stderr) console.error(result.stderr);
  process.exitCode = result.code;
}
