/* global URL */
// Which cboard graph agents use (#33 cutover): the hosted graph by default, or the local one
// when CBOARD_GRAPH_URL points at 127.0.0.1/localhost (local development and tests).
// .mcp.json reads the same variable: "${CBOARD_GRAPH_URL:-<hosted>}/mcp".
import { join } from "node:path";

export const HOSTED_GRAPH = "https://cboard-fij7.onrender.com";

/**
 * @param {Record<string, string | undefined>} env
 * @param {string} root repository root
 */
export function graphTarget(env, root) {
  const localApi = `http://127.0.0.1:${env.CBOARD_API_PORT ?? "5394"}`;
  const configured = env.CBOARD_GRAPH_URL?.trim();
  const url = new URL(configured || HOSTED_GRAPH);
  const local = url.hostname === "127.0.0.1" || url.hostname === "localhost";
  if (!local && url.protocol !== "https:") throw new Error("CBOARD_GRAPH_URL must use https");
  return local
    ? { hosted: false, api: localApi, patFile: join(root, ".local", "cboard.pat") }
    : { hosted: true, api: url.origin, patFile: join(root, ".local", "cboard-hosted.pat") };
}
