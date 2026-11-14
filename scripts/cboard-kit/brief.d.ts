import type { retryWake } from "./wait.js";
import type { Whoami } from "./mcp.js";
type WakeOptions = Parameters<typeof retryWake>[1];
interface BriefProject {
  id: string;
  title: string;
}
interface BriefNode {
  id: string;
  title: string;
  body?: string;
  status?: string;
  graphRevision?: number;
  createdAt?: string;
}
interface BriefActivity {
  revision: number;
  contributionId: string;
  status: string;
}
interface BriefFreshness {
  commitsAfterStatus?: number;
  codeCommit?: string;
  codeCommitsBehind?: number;
}
/** The recommended `cboard sync`: plain for a connected repository, `--server` for a local graph. */
interface BriefSync {
  server: string;
  patFile: string;
  /** How to run cboard; defaults to `npx @codyn06/cboard`. */
  command?: string;
  /** True for a local development graph, which needs `--server`. */
  local?: boolean;
}
interface BriefRepo {
  commitsAfter(iso: string): number | null;
  commitsSince(sha: string): number | null;
}
export interface BriefRelease {
  /** Commits on origin/main not in origin/production; null when unknown. */
  count: number | null;
  /** First-parent merge subjects in origin/production..origin/main. */
  subjects: string[];
  productionSha: string | null;
  /** Commits on origin/production not on origin/main. */
  ahead?: number;
}
/** Counts from the optional `graph_health` tool; each entry has a `count`. */
export type BriefHealth = Partial<
  Record<"orphans" | "staleOpen" | "activeHandoffs" | "unknownStatus", { count?: number }>
>;
export function formatHealthLine(health: BriefHealth | null | undefined): string;
export function gitRepo(cwd: string): BriefRepo;
export function formatReleaseLag(release: BriefRelease | null | undefined, branch?: string): string;
export function releaseLag(cwd: string, branch?: string): BriefRelease;
export function pickStatusNode<T extends BriefNode>(nodes: T[] | undefined): T | null;
export function buildBrief(options: {
  releaseBranch?: string;
  project: BriefProject;
  revision: number;
  status: BriefNode | null;
  activity: BriefActivity[];
  freshness?: BriefFreshness;
  sync?: BriefSync;
  release?: BriefRelease | null;
  health?: BriefHealth | null;
  /** Kit version shown in the header. */
  kit?: string;
  /** The project goal requirement node id from .cboard.json, if any. */
  goalNodeId?: string;
  latest?: string;
  /** The token's `whoami` result; omitted for older servers. */
  whoami?: Whoami;
  /** Checked reference projects (see references.js). */
  references?: Awaited<ReturnType<typeof import("./references.js").checkReference>>[];
  /** No Git repository: no code lag rule, no sync or release recommendations. */
  researchOnly?: boolean;
  maxBytes?: number;
}): string;
export function hookOutput(context: string): string;
export function runBrief(options: {
  api: string;
  token: string;
  fetchImpl?: typeof fetch;
  statusNodeId?: string;
  projectId?: string;
  repo?: BriefRepo;
  sync?: BriefSync;
  release?: BriefRelease | null;
  releaseBranch?: string;
  fixHint?: string;
  timeoutMs?: number;
  kit?: string;
  /** Cold-start wait (see wait.js); `budgetMs` 0 means no retry. */
  wake?: WakeOptions;
  /** Where the last good brief is kept for use as a stale fallback. */
  cacheFile?: string;
  goalNodeId?: string;
  /** Reference projects to list (name, project title, read-only). */
  references?: import("./config.js").CboardReference[];
  /** No Git repository (leave `repo` unset): see buildBrief. */
  researchOnly?: boolean;
}): Promise<string>;
/** The brief for the repository at `root`, from its .cboard.json; never throws. */
export function briefForRoot(options: {
  root: string;
  env?: Record<string, string | undefined>;
  fetchImpl?: typeof fetch;
  kitDir?: string;
  fixHint?: string;
  wake?: Partial<WakeOptions>;
}): Promise<string>;
export const CACHE_FILE: string;
