import { execFile } from "node:child_process";
import { createHash } from "node:crypto";
import { resolve } from "node:path";
import { promisify } from "node:util";
import { ContextApi, reconcile } from "./api.js";
import { fileHeadStore, type HeadStore } from "./cache.js";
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
  updated_at?: string | null;
  closed_at?: string | null;
}
export interface IssueRequest {
  owner: string;
  name: string;
  state: "all" | "open";
  limit?: number | undefined;
}
export type IssueSource = (request: IssueRequest) => Promise<GithubIssue[]>;
/** A pull request that closed an issue, with the paths it changed (at most `fileLimit` read). */
export interface ClosingPr {
  number: number;
  merged: boolean;
  changedFiles: number;
  files: string[];
}
export interface ClosingPrRequest {
  owner: string;
  name: string;
  issue: number;
  fileLimit: number;
}
export type ClosingPrSource = (request: ClosingPrRequest) => Promise<ClosingPr[]>;
export interface IssuesOptions {
  state: "all" | "open";
  limit?: number | undefined;
  /** false (--link-code off) skips linking closed issues to the files their merged PRs changed. */
  linkCode?: boolean | undefined;
}

/** Most files one issue is linked to; a PR that changed more is skipped as noise (#97). */
export const LINK_FILE_CAP = 50;

/** owner/name from an https or ssh GitHub remote URL. */
export function parseGithubRemote(remote: string) {
  const match = /github\.com[/:]([^/\s]+)\/([^/\s]+?)(?:\.git)?\/?$/i.exec(remote);
  if (!match?.[1] || !match[2])
    throw new Error(`The origin remote is not a GitHub repository: ${remote || "(none)"}`);
  return { owner: match[1], name: match[2] };
}

/** Flags: --repo, --project, --server, --token-env, --state all|open, --limit N, --link-code on|off. */
export function issuesSyncOptions(argv: string[]) {
  const result: Record<string, string> = {};
  for (let i = 0; i < argv.length; i += 2) {
    const name = argv[i]?.replace(/^--/, "");
    const value = argv[i + 1];
    if (
      !name ||
      !["repo", "project", "server", "token-env", "state", "limit", "link-code"].includes(name) ||
      !value ||
      value.startsWith("--")
    )
      throw new Error(
        "Invalid arguments; use [--state all|open] [--limit N] [--link-code on|off] [--repo PATH --project UUID --server URL --token-env ENV_NAME]",
      );
    result[name] = value;
  }
  const state = result.state ?? "all";
  if (state !== "all" && state !== "open") throw new Error("--state must be all|open");
  const limit = result.limit === undefined ? undefined : Number(result.limit);
  if (limit !== undefined && !(Number.isInteger(limit) && limit > 0))
    throw new Error("--limit must be a positive integer");
  const link = result["link-code"] ?? "on";
  if (link !== "on" && link !== "off") throw new Error("--link-code must be on|off");
  return {
    ...result,
    state,
    linkCode: link === "on",
    ...(limit === undefined ? {} : { limit }),
  } as Record<string, string> & IssuesOptions;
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

const CLOSING_PRS = `query($owner:String!,$name:String!,$n:Int!,$files:Int!){repository(owner:$owner,name:$name){issue(number:$n){closedByPullRequestsReferences(first:5){nodes{number merged changedFiles files(first:$files){nodes{path}}}}}}}`;

interface ClosingPrNode {
  number: number;
  merged: boolean;
  changedFiles: number;
  files?: { nodes?: { path: string }[] };
}
const closingPrs = (data: unknown): ClosingPr[] =>
  (
    (
      data as {
        data?: {
          repository?: {
            issue?: { closedByPullRequestsReferences?: { nodes?: (ClosingPrNode | null)[] } };
          };
        };
      }
    ).data?.repository?.issue?.closedByPullRequestsReferences?.nodes ?? []
  )
    .filter((p): p is ClosingPrNode => !!p)
    .map((p) => ({
      number: p.number,
      merged: p.merged,
      changedFiles: p.changedFiles,
      files: (p.files?.nodes ?? []).map((f) => f.path),
    }));

/** One GraphQL request per issue; gh api first, GITHUB_TOKEN with fetch when gh is missing or fails. */
export const githubClosingPrs: ClosingPrSource = async ({ owner, name, issue, fileLimit }) => {
  try {
    const { stdout } = await run("gh", [
      "api",
      "graphql",
      "-f",
      `query=${CLOSING_PRS}`,
      "-f",
      `owner=${owner}`,
      "-f",
      `name=${name}`,
      "-F",
      `n=${String(issue)}`,
      "-F",
      `files=${String(fileLimit)}`,
    ]);
    return closingPrs(JSON.parse(stdout));
  } catch (error) {
    const token = process.env.GITHUB_TOKEN?.trim();
    if (!token) throw new Error(NO_ACCESS, { cause: error });
    const response = await fetch("https://api.github.com/graphql", {
      method: "POST",
      headers: {
        authorization: `Bearer ${token}`,
        "content-type": "application/json",
        "user-agent": "cboard",
      },
      body: JSON.stringify({
        query: CLOSING_PRS,
        variables: { owner, name, n: issue, files: fileLimit },
      }),
    });
    if (!response.ok)
      throw new Error(`GitHub API ${String(response.status)} for graphql`, { cause: error });
    return closingPrs(await response.json());
  }
};

/** Stable namespace of the issue mirror for a repository (also how docs sync finds issue nodes). */
export const issuesNamespace = (repo: string) =>
  `issues:${createHash("sha256").update(repo).digest("hex").slice(0, 32)}`;

/** Namespace that owns the issue -> file edges, apart from the issues' so neither sync retires the other's edges. */
export const issueLinksNamespace = (repo: string) =>
  `issue-links:${createHash("sha256").update(repo).digest("hex").slice(0, 32)}`;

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

interface LinkCache {
  v: 1;
  issues: Record<string, { stamp: string; files: string[] }>;
}

/**
 * Edges "issue implements file" for closed issues whose merged pull requests changed files that
 * exist in the code snapshot. Files per issue are cached by the issue's updated_at stamp, so an
 * unchanged issue costs no request. Reconciled in a namespace of its own: only these edges are
 * added or retired, hand-written edges are never touched.
 */
async function linkIssuesToCode(
  api: ContextApi,
  identity: { repo: string; namespace: string },
  issues: GithubIssue[],
  complete: boolean,
  source: ClosingPrSource,
  store: HeadStore | undefined,
  repoNode: { provenance: Location[] },
) {
  const { owner, name } = parseGithubRemote(identity.repo);
  const issuesNs = issuesNamespace(identity.repo);
  const cacheKey = `issue-prs|${identity.repo}`;
  let cache: LinkCache = { v: 1, issues: {} };
  try {
    const parsed = JSON.parse(store?.get(cacheKey) ?? "null") as LinkCache | null;
    if (parsed?.v === 1) cache = parsed;
  } catch {
    /* unreadable cache: fetch again */
  }
  // A partial list (--state open, --limit) did not see every issue: keep the others' links.
  const reopened = new Set(issues.filter((i) => i.state !== "closed").map((i) => String(i.number)));
  const next: LinkCache = {
    v: 1,
    issues: complete
      ? {}
      : Object.fromEntries(Object.entries(cache.issues).filter(([k]) => !reopened.has(k))),
  };
  let fetched = 0;
  let failed = 0;
  const lostKeys = new Set<string>();
  const closed = issues.filter((x) => x.state === "closed");
  for (const i of closed) {
    const key = String(i.number);
    const stamp = i.updated_at ?? i.closed_at ?? "";
    const hit = cache.issues[key];
    if (hit && stamp && hit.stamp === stamp) {
      next.issues[key] = hit;
      continue;
    }
    if ((fetched + failed) % 50 === 49)
      console.error(
        `linking issues to code: ${String(fetched + failed + 1)} lookups (${String(closed.length)} closed issues)`,
      );
    try {
      const prs = await source({ owner, name, issue: i.number, fileLimit: LINK_FILE_CAP });
      fetched++;
      const files = new Set<string>();
      for (const pr of prs)
        if (pr.merged && pr.changedFiles <= LINK_FILE_CAP) pr.files.forEach((p) => files.add(p));
      next.issues[key] = { stamp, files: [...files].sort() };
    } catch {
      failed++;
      if (hit) next.issues[key] = hit;
      else lostKeys.add(key);
    }
  }
  try {
    store?.set(cacheKey, JSON.stringify(next));
  } catch {
    /* an unwritable cache only costs requests next time */
  }
  const fileIds = new Map(
    (await api.nodeHeads(identity.namespace)).rows
      .filter((n) => n.type === "file" && n.lifecycle === "active")
      .map((n) => [n.clientKey, n.id] as const),
  );
  const issueIds = new Map(
    (await api.nodeHeads(issuesNs)).rows
      .filter((n) => n.type === "open_issue" && n.lifecycle === "active")
      .map((n) => [n.clientKey, n.id] as const),
  );
  const commit = repoNode.provenance[0]?.commit ?? "";
  const anchors = new Map<string, string>();
  const edges: Snapshot["edges"] = [];
  for (const number of Object.keys(next.issues).map(Number)) {
    const from = `${issuesNs}:#${String(number)}`;
    const fromId = issueIds.get(from);
    if (!fromId) continue;
    const present = (next.issues[String(number)]?.files ?? [])
      .map((path) => ({ path, to: `${identity.namespace}:${path}` }))
      .filter((f) => fileIds.has(f.to))
      .slice(0, LINK_FILE_CAP);
    for (const { path, to } of present) {
      anchors.set(from, fromId);
      anchors.set(to, fileIds.get(to) ?? "");
      edges.push({
        type: "implements",
        from,
        to,
        provenance: [{ kind: "repo", repo: identity.repo, commit, path, startLine: 1, endLine: 1 }],
        derivation: "inferred",
        properties: {},
      });
    }
  }
  // A failed lookup with nothing cached must not look like "no files": keep its current edges.
  if (lostKeys.size) {
    const fileKeys = new Map([...fileIds].map(([key, id]) => [id, key] as const));
    const issueKeys = new Map([...issueIds].map(([key, id]) => [id, key] as const));
    const linksNs = issueLinksNamespace(identity.repo);
    for (const e of await api.edgeHeads(linksNs)) {
      const from = issueKeys.get(e.from);
      const to = fileKeys.get(e.to);
      if (e.type !== "implements" || e.properties.contextNamespace !== linksNs || !from || !to)
        continue;
      if (!lostKeys.has(from.slice(from.lastIndexOf("#") + 1))) continue;
      anchors.set(from, e.from);
      anchors.set(to, e.to);
      edges.push({
        type: "implements",
        from,
        to,
        provenance: e.provenance,
        derivation: e.derivation,
        properties: {},
      });
    }
  }
  const result = await reconcile(
    api,
    { nodes: [], edges },
    issueLinksNamespace(identity.repo),
    complete,
    anchors,
  );
  return {
    links: edges.length,
    linkRequests: fetched,
    linkFailures: failed,
    linkContributions: result.contributions,
  };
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
  links?: { source: ClosingPrSource; store?: HeadStore | undefined },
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
  const linked =
    links && options.linkCode !== false
      ? await linkIssuesToCode(api, identity, issues, complete, links.source, links.store, repoNode)
      : {};
  return { issues: issues.length, contributions: result.contributions, ...linked };
}

export async function issuesSync(
  argv: string[],
  source: IssueSource = githubSource,
  closing: ClosingPrSource = githubClosingPrs,
) {
  const args = issuesSyncOptions(argv);
  const root = resolve(args.repo ?? process.cwd());
  const { project, token, server } = resolveSync(args, root);
  const heads = fileHeadStore();
  const result = await runIssuesSync(
    new ContextApi(server, project, token, { heads }),
    repository(root),
    source,
    { state: args.state, limit: args.limit, linkCode: args.linkCode },
    { source: closing, store: heads },
  );
  console.log(JSON.stringify(result));
}
