// Which cboard graph agents use: the server in .cboard.json (default http://127.0.0.1:3847),
// or CBOARD_GRAPH_URL when set. A thin view over the portable kit's config; .mcp.json reads
// the same variable: "${CBOARD_GRAPH_URL:-<server>}/mcp".
import { DEFAULT_SERVER, resolveConfig } from "./cboard-kit/config.js";

// Kept under the historical export name for backwards compatibility.
export const HOSTED_GRAPH = DEFAULT_SERVER;

/**
 * @param {Record<string, string | undefined>} env
 * @param {string} root repository root
 */
export function graphTarget(env, root) {
  const config = resolveConfig(env, root);
  return { hosted: config.hosted, api: config.api, patFile: config.tokenFile };
}
