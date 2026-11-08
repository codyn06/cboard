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
}
interface BriefRepo {
  commitsAfter(iso: string): number | null;
  commitsSince(sha: string): number | null;
}
export function gitRepo(cwd: string): BriefRepo;
export function pickStatusNode<T extends BriefNode>(nodes: T[] | undefined): T | null;
export function buildBrief(options: {
  project: BriefProject;
  revision: number;
  status: BriefNode | null;
  activity: BriefActivity[];
  freshness?: BriefFreshness;
  sync?: BriefSync;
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
  timeoutMs?: number;
}): Promise<string>;
