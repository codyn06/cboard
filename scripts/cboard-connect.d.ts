export const CBOARD_ROOT: string;
export const KIT_FILES: string[];
export const KIT_DIR: string;
export function kitVersion(): string;
export const SKILL_PATH: string;
export const BLOCK_START: string;
export const BLOCK_END: string;
export const ATTR_START: string;
export const ATTR_END: string;
export class ConnectError extends Error {}
export function connect(options?: {
  repo?: string;
  project?: string;
  server?: string;
  hooks?: boolean;
  agents?: boolean;
  skill?: boolean;
  /** Reference projects to add or update (read-only access through their own token). */
  references?: { name: string; projectId: string; tokenFile?: string }[];
  /** Names of references to remove (their token files are left in place). */
  removeReferences?: string[];
  strict?: boolean;
  /** Alias of clients: ["codex"]. */
  codex?: boolean;
  /** Agents to write MCP config for (gemini, agy, codex, cursor, vscode). */
  clients?: string[];
  env?: Record<string, string | undefined>;
  /** Is this command on PATH? (agy only; injectable for tests.) */
  hasCommand?: (cmd: string) => boolean;
  /** Runs a command and returns its exit status and output (injectable for tests). */
  run?: (
    cmd: string,
    args: string[],
    opts?: { cwd?: string; inherit?: boolean; timeoutMs?: number },
  ) => { status: number; stdout: string; stderr: string };
}): ConnectResult;
export interface ConnectResult {
  code: number;
  changed: string[];
  warnings: string[];
  lines: string[];
  /** Registered agents; opaque, pass the whole result to finishAgents. */
  agents?: unknown[];
  agentLines?: { at: number; count: number };
  oauth?: { server: string; projectId: string; repo: string };
}
/** Checks the registered agents, signs Codex in when a terminal is attached, and rewrites the agent lines. */
export function finishAgents(
  result: ConnectResult,
  options?: Parameters<typeof connectWithLogin>[0],
): Promise<ConnectResult>;
export function connectWithLogin(
  options?: Parameters<typeof connect>[0] & {
    noLogin?: boolean;
    login?: {
      fetchImpl?: typeof fetch;
      open?: ((url: string) => void) | null;
      sleep?: (ms: number) => Promise<void>;
      now?: () => number;
      print?: (line: string) => void;
      interactive?: boolean;
    };
  },
): Promise<ConnectResult>;
export function setGoal(options: {
  repo: string;
  goal: string;
  env?: Record<string, string | undefined>;
  fetchImpl?: typeof fetch;
}): Promise<{ action: "created" | "revised" | "unchanged"; nodeId: string }>;
