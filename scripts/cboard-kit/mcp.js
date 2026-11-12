/* global fetch, AbortSignal */
// Minimal client for a cboard /mcp endpoint, shared by the cboard kit scripts.
// Never logs the token or response content.

export class McpError extends Error {
  /**
   * @param {"unauthorized" | "error"} kind
   * @param {string} message
   * @param {boolean} [transient] network failure, timeout or 5xx: worth retrying (cold start)
   */
  constructor(kind, message, transient = false) {
    super(message);
    this.name = "McpError";
    this.kind = kind;
    this.transient = transient;
  }
}

/** Calls one MCP tool and returns its parsed JSON payload (the tool's text content). */
export async function mcpCall({
  api,
  token,
  name,
  args = {},
  fetchImpl = fetch,
  timeoutMs = 5000,
}) {
  if (!token) throw new McpError("unauthorized", "no PAT");
  let res;
  try {
    res = await fetchImpl(`${api}/mcp`, {
      method: "POST",
      signal: AbortSignal.timeout(timeoutMs),
      headers: {
        authorization: `Bearer ${token}`,
        "content-type": "application/json",
        accept: "application/json, text/event-stream",
      },
      body: JSON.stringify({
        jsonrpc: "2.0",
        id: 1,
        method: "tools/call",
        params: { name, arguments: args },
      }),
    });
  } catch {
    throw new McpError("error", `${name}: request failed`, true);
  }
  if (res.status === 401 || res.status === 403)
    throw new McpError("unauthorized", `${name}: ${res.status}`);
  if (res.status >= 500) throw new McpError("error", `${name}: ${res.status}`, true);
  let body;
  try {
    body = await res.json();
  } catch {
    throw new McpError("error", `${name}: response is not JSON`);
  }
  const result = body?.result;
  const text = result?.content?.[0]?.text;
  if (!res.ok || !result || result.isError || typeof text !== "string") {
    throw new McpError("error", `${name}: tool error`);
  }
  try {
    return JSON.parse(text);
  } catch {
    throw new McpError("error", `${name}: tool output is not JSON`);
  }
}
