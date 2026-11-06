export class McpError extends Error {
  readonly kind: "unauthorized" | "error";
  constructor(kind: "unauthorized" | "error", message: string);
}
export function mcpCall(options: {
  api: string;
  token: string;
  name: string;
  args?: Record<string, unknown>;
  fetchImpl?: typeof fetch;
  timeoutMs?: number;
}): Promise<unknown>;
