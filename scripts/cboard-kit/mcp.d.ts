export class McpError extends Error {
  readonly kind: "unauthorized" | "error";
  /** True for a network failure, timeout or 5xx: worth retrying while the service wakes. */
  readonly transient: boolean;
  constructor(kind: "unauthorized" | "error", message: string, transient?: boolean);
}
export function mcpCall(options: {
  api: string;
  token: string;
  name: string;
  args?: Record<string, unknown>;
  fetchImpl?: typeof fetch;
  timeoutMs?: number;
}): Promise<unknown>;
