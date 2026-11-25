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
export const LOGIN_COMMAND: string;
export const RENEW_COMMAND: string;
export interface Whoami {
  scopes: string[];
  readOnly: boolean;
  expiresAt?: string;
  daysRemaining?: number;
  role?: string;
}
export function fetchWhoami(call: () => Promise<unknown>): Promise<Whoami | null>;
export function describeWhoami(me: Whoami): {
  readOnly: boolean;
  scopes: string;
  expires: string;
  warning: string;
};
