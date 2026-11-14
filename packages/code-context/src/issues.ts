import { execFile } from "node:child_process";
import { createHash } from "node:crypto";
import { resolve } from "node:path";
import { promisify } from "node:util";
import { ContextApi, reconcile } from "./api.js";
import { fileHeadStore } from "./cache.js";
import { resolveSync } from "./cli.js";
import { repository } from "./extract.js";
import type { Location, NodeInput, Snapshot } from "./model.js";

const run = promisify(execFile);
const BODY_MAX = 4000;

export interface GithubIssue {
  number: number;
  title: string;
  body?: string | null;
  state: string;
  html_url: string;
  labels?: (string | { name?: string })[];
  state_reason?: string | null;
  pull_request?: unknown;
}
export interface IssueRequest {
  owner: string;
  name: string;
  state: "all" | "open";
  limit?: number | undefined;
}
export type IssueSource = (request: IssueRequest) => Promise<GithubIssue[]>;
export interface IssuesOptions {
  state: "all" | "open";
  limit?: number | undefined;
}

/** owner/name from an https or ssh GitHub remote URL. */
export function parseGithubRemote(remote: string) {
  const match = /github\.com[/:]([^/\s]+)\/([^/\s]+?)(?:\.git)?\/?$/i.exec(remote);
  if (!match?.[1] || !match[2])
    throw new Error(`The origin remote is not a GitHub repository: ${remote || "(none)"}`);
  return { owner: match[1], name: match[2] };
}

/** Flags: --repo, --project, --server, --token-env, --state all|open, --limit N. */
export function issuesSyncOptions(argv: string[]) {
  const result: Record<string, string> = {};
  for (let i = 0; i < argv.length; i += 2) {
    const name = argv[i]?.replace(/^--/, "");
    const value = argv[i + 1];
    if (
      !name ||
      !["repo", "project", "server", "token-env", "state", "limit"].includes(name) ||
      !value ||
      value.startsWith("--")
    )
      throw new Error(
        "Invalid arguments; use [--state all|open] [--limit N] [--repo PATH --project UUID --server URL --token-env ENV_NAME]",
      );
    result[name] = value;
  }
  const state = result.state ?? "all";
  if (state !== "all" && state !== "open") throw new Error("--state must be all|open");
  const limit = result.limit === undefined ? undefined : Number(result.limit);
  if (limit !== undefined && !(Number.isInteger(limit) && limit > 0))
    throw new Error("--limit must be a positive integer");
  return { ...result, state, ...(limit === undefined ? {} : { limit }) } as Record<string, string> &
    IssuesOptions;
}

const NO_ACCESS =
  "Cannot read GitHub issues: install and authenticate the gh CLI (gh auth login) or set GITHUB_TOKEN";

/** gh api first; GITHUB_TOKEN with fetch when gh is missing or fails. */
export const githubSource: IssueSource = async ({ owner, name, state, limit }) => {
  const path = `repos/${owner}/${name}/issues?state=${state}&per_page=100`;
  try {
    const { stdout } = await run("gh", ["api", "--paginate", path, "--jq", ".[]"], {
      maxBuffer: 256 * 1024 * 1024,
    });
    return stdout
      .split("\n")
      .filter(Boolean)
      .map((line) => JSON.parse(line) as GithubIssue);
  } catch (error) {
    const token = process.env.GITHUB_TOKEN?.trim();
    if (!token) throw new Error(NO_ACCESS, { cause: error });
    return fetchIssues(path, token, limit);
  }
};

async function fetchIssues(path: string, token: string, limit?: number): Promise<GithubIssue[]> {
  const issues: GithubIssue[] = [];
  for (let page = 1; ; page++) {
    const response = await fetch(`https://api.github.com/${path}&page=${String(page)}`, {
      headers: {
        authorization: `Bearer ${token}`,
        accept: "application/vnd.github+json",
        "user-agent": "cboard",
      },
    });
    if (!response.ok) throw new Error(`GitHub API ${String(response.status)} for ${path}`);
    const batch = (await response.json()) as GithubIssue[];
    issues.push(...batch);
    // Pull requests are dropped later, so the limit is applied there, not here.
    if (batch.length < 100 || (limit !== undefined && issues.length >= limit * 4)) return issues;
  }
}

/** Stable namespace of the issue mirror for a repository (also how docs sync finds issue nodes). */
export const issuesNamespace = (repo: string) =>
  `issues:${createHash("sha256").update(repo).digest("hex").slice(0, 32)}`;

const labelNames = (i: GithubIssue) =>
  (i.labels ?? []).map((l) => (typeof l === "string" ? l : l.name)).filter((l): l is string => !!l);

/**
 * open -> open. Closed: label wontfix or state_reason not_planned -> wontfix; label duplicate or
 * invalid (or state_reason duplicate) -> moot; otherwise resolved. A wontfix label wins over
 * duplicate/invalid, and both labels win over the state_reason.
 */
export function issueStatus(i: GithubIssue): string {
  if (i.state === "open") return "open";
  const labels = labelNames(i).map((l) => l.toLowerCase());
  if (labels.includes("wontfix")) return "wontfix";
  if (labels.includes("duplicate") || labels.includes("invalid")) return "moot";
  if (i.state_reason === "not_planned") return "wontfix";
  if (i.state_reason === "duplicate") return "moot";
  return "resolved";
}

function snapshotOf(issues: GithubIssue[], namespace: string, repoKey: string): Snapshot {
  const nodes: NodeInput[] = [];
  const edges: Snapshot["edges"] = [];
  for (const i of issues) {
    const clientKey = `${namespace}:#${String(i.number)}`;
    // Issue nodes cite the issue URL (the graph's url provenance), not a repository commit.
    const provenance = [{ kind: "url", ref: i.html_url }] as unknown as Location[];
    const full = (i.body ?? "").trim();
    nodes.push({
      clientKey,
      namespace,
      type: "open_issue",
      title: `#${String(i.number)} ${i.title}`.slice(0, 300),
      body: full.slice(0, BODY_MAX),
      status: issueStatus(i),
      properties: {
        url: i.html_url,
        labels: labelNames(i),
        ...(full.length > BODY_MAX ? { bodyTruncated: true } : {}),
      },
      provenance,
      derivation: "extracted",
    });
    edges.push({
      type: "part_of",
      from: clientKey,
      to: repoKey,
      provenance,
      derivation: "extracted",
      properties: {},
    });
  }
  return { nodes, edges };
}

/**
 * Mirrors issues into the graph with the code sync's reconcile, in its own namespace. When the
 * list is partial (--state open or --limit) unseen issues are kept, not superseded.
 */
export async function runIssuesSync(
  api: ContextApi,
  identity: { repo: string; namespace: string },
  source: IssueSource,
  options: IssuesOptions,
) {
  const { owner, name } = parseGithubRemote(identity.repo);
  const repoKey = `${identity.namespace}:.`;
  const repoNode = (
    await api.all({ namespace: identity.namespace, types: "repository" })
  ).nodes.find((n) => n.clientKey === repoKey && n.lifecycle === "active");
  if (!repoNode)
    throw new Error("The repository node is missing from the graph; run `cboard sync` first");
  const namespace = issuesNamespace(identity.repo);
  const fetched = await source({ owner, name, state: options.state, limit: options.limit });
  const issues = fetched
    .filter((i) => !i.pull_request)
    .sort((a, b) => a.number - b.number)
    .slice(0, options.limit);
  const snapshot = snapshotOf(issues, namespace, repoKey);
  const complete = options.state === "all" && options.limit === undefined;
  const result = await reconcile(
    api,
    snapshot,
    namespace,
    complete,
    new Map([[repoKey, repoNode.id]]),
  );
  return { issues: issues.length, contributions: result.contributions };
}

export async function issuesSync(argv: string[], source: IssueSource = githubSource) {
  const args = issuesSyncOptions(argv);
  const root = resolve(args.repo ?? process.cwd());
  const { project, token, server } = resolveSync(args, root);
  const result = await runIssuesSync(
    new ContextApi(server, project, token, { heads: fileHeadStore() }),
    repository(root),
    source,
    { state: args.state, limit: args.limit },
  );
  console.log(JSON.stringify(result));
}
