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
}): { code: number; changed: string[]; warnings: string[]; lines: string[] };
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
): Promise<{ code: number; changed: string[]; warnings: string[]; lines: string[] }>;
export function setGoal(options: {
  repo: string;
  goal: string;
  env?: Record<string, string | undefined>;
  fetchImpl?: typeof fetch;
}): Promise<{ action: "created" | "revised" | "unchanged"; nodeId: string }>;
