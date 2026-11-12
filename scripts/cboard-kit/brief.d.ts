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
/** Where the recommended `cboard-context sync` sends code nodes. */
interface BriefSync {
  server: string;
  patFile: string;
  /** How to run cboard-context; defaults to `npx cboard-context`. */
  command?: string;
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
}): Promise<string>;
/** The brief for the repository at `root`, from its .cboard.json; never throws. */
export function briefForRoot(options: {
  root: string;
  env?: Record<string, string | undefined>;
  fetchImpl?: typeof fetch;
  kitDir?: string;
  fixHint?: string;
}): Promise<string>;
