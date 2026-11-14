import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { posix, resolve } from "node:path";
import { ContextApi, reconcile } from "./api.js";
import { fileHeadStore } from "./cache.js";
import { options, resolveSync } from "./cli.js";
import { repository } from "./extract.js";
import { issuesNamespace, parseGithubRemote } from "./issues.js";
import { globMatcher } from "./languages.js";
import type { Location, Snapshot } from "./model.js";

/** `.cboard.json` `docs` block: globs relative to the repository root. */
export interface DocsConfig {
  include?: string[];
  exclude?: string[];
}

const DEFAULT_INCLUDE = ["README.md", "docs/**/*.md", "docs/adr/**", "adr/**", "docs/decisions/**"];
const ADR = ["docs/adr/**", "adr/**", "docs/decisions/**"].map(globMatcher);
const PLAN = globMatcher("docs/plans/**");
const MARKDOWN = /\.(md|markdown)$/i;
/** The server stores 8192 bytes; leave room like the code layer does. */
const BODY_BYTES = 7800;

/** The optional `docs` block of `.cboard.json`; malformed values are ignored. */
export function docsConfig(root: string): DocsConfig {
  let parsed: unknown;
  try {
    parsed = JSON.parse(readFileSync(resolve(root, ".cboard.json"), "utf8"));
  } catch {
    return {};
  }
  const found: unknown = (parsed as { docs?: unknown } | null)?.docs;
  if (typeof found !== "object" || !found) return {};
  const docs = found as Record<string, unknown>;
  const globs = (value: unknown) =>
    Array.isArray(value) ? value.filter((v): v is string => typeof v === "string") : undefined;
  const config: DocsConfig = {};
  const include = globs(docs.include),
    exclude = globs(docs.exclude);
  if (include) config.include = include;
  if (exclude) config.exclude = exclude;
  return config;
}

function capBody(text: string): { body: string; truncated: boolean } {
  if (Buffer.byteLength(text) <= BODY_BYTES) return { body: text, truncated: false };
  let bytes = 0,
    body = "";
  for (const character of text) {
    const size = Buffer.byteLength(character);
    if (bytes + size > BODY_BYTES) break;
    bytes += size;
    body += character;
  }
  return { body, truncated: true };
}

const plain = (s: string) =>
  s
    .replace(/\*\*|`/g, "")
    .replace(/\[([^\]]+)\]\([^)]*\)/g, "$1")
    .replace(/\s+/g, " ")
    .trim();
const slugOf = (s: string) =>
  plain(s)
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "")
    .slice(0, 60) || "section";

export interface Section {
  heading: string;
  /** Heading line plus content, H3 and deeper folded in. */
  text: string;
  startLine: number;
  endLine: number;
  /** No content except headings. */
  headingOnly: boolean;
}

/** Splits Markdown at H2 headings (fenced code is skipped). Merges heading-only fragments. */
export function parseMarkdown(text: string): {
  title: string | undefined;
  intro: string;
  sections: Section[];
} {
  const lines = text.split(/\r?\n/);
  let title: string | undefined;
  const introLines: string[] = [];
  const raw: { heading: string; lines: string[]; start: number; content: boolean }[] = [];
  let fence = "";
  lines.forEach((line, index) => {
    const mark = /^\s*(```+|~~~+)/.exec(line)?.[1];
    let heading: RegExpExecArray | null = null;
    if (mark) {
      if (!fence) fence = mark;
      else if (mark === fence) fence = "";
    } else if (!fence) heading = /^(#{1,6})\s+(.+?)\s*#*\s*$/.exec(line);
    const level = heading?.[1]?.length ?? 0;
    const current = raw[raw.length - 1];
    if (heading && level === 1 && !title && !current) title = plain(heading[2] ?? "");
    else if (heading && level <= 2) {
      raw.push({
        heading: plain(heading[2] ?? ""),
        lines: [line],
        start: index + 1,
        content: false,
      });
    } else if (current) {
      current.lines.push(line);
      if (!heading && line.trim()) current.content = true;
    } else introLines.push(line);
  });
  const sections: Section[] = raw.map((r) => ({
    heading: r.heading,
    text: r.lines.join("\n").trimEnd(),
    startLine: r.start,
    endLine: r.start + r.lines.length - 1,
    headingOnly: !r.content,
  }));
  // A heading-only fragment joins the section before it (its parent), else the one after it.
  const merged: Section[] = [];
  let pending: Section[] = [];
  for (const s of sections) {
    if (s.headingOnly) {
      const previous = merged[merged.length - 1];
      if (previous) {
        previous.text += `\n\n${s.text}`;
        previous.endLine = s.endLine;
      } else pending.push(s);
      continue;
    }
    if (pending.length) {
      s.text = `${pending.map((p) => p.text).join("\n\n")}\n\n${s.text}`;
      s.startLine = pending[0]?.startLine ?? s.startLine;
      pending = [];
    }
    merged.push(s);
  }
  return { title, intro: introLines.join("\n").trim(), sections: merged };
}

/** Maps an ADR status to the decision vocabulary; unknown wording gives no status. */
export function adrStatus(text: string): string | undefined {
  let value = /^\s*[*_]*status[*_]*\s*:[*_]*\s*(.+)$/im.exec(text)?.[1];
  value ??= /^#{1,6}\s+status\s*\r?\n+\s*(\S.*)$/im.exec(text)?.[1];
  const word = value ? plain(value).toLowerCase() : "";
  if (/^(accepted|approved|adopted)/.test(word)) return "accepted";
  if (/^decided/.test(word)) return "decided";
  if (/^(proposed|draft|pending)/.test(word)) return "proposed";
  if (/^rejected/.test(word)) return "rejected";
  if (/^(superseded|deprecated|obsolete)/.test(word)) return "superseded";
  return undefined;
}

const MD_LINK = /\[([^\]]*)\]\(\s*<?([^)\s>]+)>?(?:\s+["'][^)]*["'])?\s*\)/g;
const ISSUE_URL = /https?:\/\/github\.com\/([^/\s]+)\/([^/\s#?)]+)\/issues\/(\d+)/gi;
const SCHEME = /^[a-z][a-z0-9+.-]*:/i;

/** Text without fenced code and inline code, so examples are not mistaken for references. */
function withoutCode(text: string): string {
  let fence = "";
  const out: string[] = [];
  for (const line of text.split(/\r?\n/)) {
    const mark = /^\s*(```+|~~~+)/.exec(line)?.[1];
    if (mark) {
      if (!fence) fence = mark;
      else if (mark === fence) fence = "";
    } else if (!fence) out.push(line.replace(/`[^`]*`/g, ""));
  }
  return out.join("\n");
}

/**
 * Relative links (`path`, `anchor`; path "" is the same file) and issue numbers of this
 * repository (`#123` or its github.com issue URL) found in prose. Other URLs are ignored.
 */
export function references(text: string, github?: { owner: string; name: string }) {
  const links: { path: string; anchor: string }[] = [];
  const issues = new Set<number>();
  const same = (owner?: string, name?: string) =>
    !!github &&
    owner?.toLowerCase() === github.owner.toLowerCase() &&
    name?.toLowerCase() === github.name.toLowerCase();
  const issueUrls = (value: string) => {
    for (const m of value.matchAll(ISSUE_URL)) if (same(m[1], m[2])) issues.add(Number(m[3]));
    return value.replace(ISSUE_URL, " ");
  };
  const rest = withoutCode(text).replace(MD_LINK, (_whole, label: string, href: string) => {
    if (SCHEME.test(href)) issueUrls(href);
    else {
      const hash = href.indexOf("#");
      const path = hash < 0 ? href : href.slice(0, hash);
      const anchor = hash < 0 ? "" : href.slice(hash + 1);
      if (path || anchor) links.push({ path, anchor });
    }
    return label;
  });
  if (github)
    // shortcut: prose like "priority #1" still links when issue 1 is mirrored; only #N glued to a
    // word, "#" or "&" is skipped. Upgrade to a Markdown-aware parser if that misfires.
    for (const m of issueUrls(rest).matchAll(/(?<=^|[\s(\x5b])#(\d+)\b/g)) issues.add(Number(m[1]));
  return { links, issues: [...issues] };
}

export interface DocsSummary {
  files: number;
  sections: number;
  truncated: number;
}

/** Reads the committed HEAD tree and builds the docs-layer snapshot. */
export function extractDocs(
  root: string,
  config: DocsConfig = {},
): Snapshot & {
  repo: string;
  commit: string;
  namespace: string;
  codeNamespace: string;
  /** Client key of the code sync's repository node, which file nodes link to (not in `nodes`). */
  repoKey: string;
  /** `#123` / issue URL references by linking node; docsSync turns known ones into edges. */
  issueRefs: { from: string; number: number; path: string }[];
  summary: DocsSummary;
} {
  root = resolve(root);
  const { repo, commit, namespace: codeNamespace } = repository(root);
  let github: { owner: string; name: string } | undefined;
  try {
    github = parseGithubRemote(repo);
  } catch {
    // No GitHub origin: issue references are not resolvable.
  }
  const namespace = codeNamespace.replace(/^code:/, "docs:");
  const nodes: Snapshot["nodes"] = [],
    edges: Snapshot["edges"] = [];
  const summary: DocsSummary = { files: 0, sections: 0, truncated: 0 };
  const location = (path: string, startLine = 1, endLine = startLine): Location[] => [
    { kind: "repo", repo, commit, path, startLine, endLine },
  ];
  const add = (
    path: string,
    symbol: string,
    type: string,
    title: string,
    body: string,
    start: number,
    end: number,
    status?: string,
    properties: Record<string, unknown> = {},
  ) => {
    const clientKey = `${namespace}:${path}${symbol ? `#${symbol}` : ""}`;
    const capped = capBody(body);
    title = title.length > 300 ? `${title.slice(0, 299)}…` : title;
    if (clientKey.length > 1024) throw new Error(`Document identity exceeds graph limits: ${path}`);
    nodes.push({
      clientKey,
      namespace,
      type,
      title,
      body: capped.body,
      ...(status ? { status } : {}),
      properties: capped.truncated ? { ...properties, bodyTruncated: true } : properties,
      provenance: location(path, start, end),
      derivation: "extracted",
    });
    if (capped.truncated) summary.truncated++;
    return clientKey;
  };
  const link = (type: string, from: string, to: string, path: string) =>
    edges.push({
      type,
      from,
      to,
      provenance: location(path),
      derivation: "extracted",
      properties: {},
    });
  // One repository node for every layer: the code sync's (`cboard sync` creates it; docs sync requires it).
  const repoKey = `${codeNamespace}:.`;
  const issueRefs: { from: string; number: number; path: string }[] = [];
  const fileLinks: { from: string; path: string; target: string; anchor: string }[] = [];
  const fileKeys = new Map<string, string>();
  const sectionKeys = new Map<string, Map<string, string>>();
  const scan = (from: string, path: string, text: string) => {
    const found = references(text, github);
    for (const number of found.issues) issueRefs.push({ from, number, path });
    for (const l of found.links) {
      let target = l.path;
      try {
        target = decodeURIComponent(target);
      } catch {
        // Keep the raw path.
      }
      target = target.startsWith("/") ? target.slice(1) : posix.join(posix.dirname(path), target);
      fileLinks.push({ from, path, target: posix.normalize(target), anchor: l.anchor });
    }
  };

  const include = (config.include?.length ? config.include : DEFAULT_INCLUDE).map(globMatcher);
  const exclude = (config.exclude ?? []).map(globMatcher);
  const tracked = execFileSync("git", ["ls-tree", "-r", "-z", commit], {
    cwd: root,
    encoding: "utf8",
    maxBuffer: Infinity,
  })
    .split("\0")
    .filter(Boolean)
    .flatMap((entry) => {
      const tab = entry.indexOf("\t");
      const [mode, type, sha] = entry.slice(0, tab).split(/\s+/);
      const path = entry.slice(tab + 1);
      return type === "blob" && mode !== "120000" && sha && MARKDOWN.test(path)
        ? [{ path, sha }]
        : [];
    })
    .filter(({ path }) => include.some((m) => m(path)) && !exclude.some((m) => m(path)))
    .sort((a, b) => (a.path < b.path ? -1 : 1));

  for (const { path, sha } of tracked) {
    const text = execFileSync("git", ["cat-file", "blob", sha], {
      cwd: root,
      encoding: "utf8",
      maxBuffer: Infinity,
    }).replace(new RegExp(`^${String.fromCharCode(0xfeff)}`), "");
    const parsed = parseMarkdown(text);
    const isAdr = ADR.some((m) => m(path));
    const type = isAdr ? "decision" : PLAN(path) ? "plan" : "source";
    const status = isAdr ? adrStatus(text) : type === "plan" ? "planned" : "recorded";
    const lineCount = text.split(/\r?\n/).length;
    const fileKey = add(
      path,
      "",
      type,
      parsed.title || posix.basename(path),
      isAdr ? text : parsed.intro,
      1,
      lineCount,
      status,
      { path },
    );
    summary.files++;
    link("derived_from", fileKey, repoKey, path);
    fileKeys.set(path, fileKey);
    scan(fileKey, path, parsed.intro);
    const sectionsBySlug = new Map<string, string>();
    sectionKeys.set(path, sectionsBySlug);
    const used = new Map<string, number>();
    for (const section of parsed.sections) {
      const base = slugOf(section.heading);
      const n = (used.get(base) ?? 0) + 1;
      used.set(base, n);
      const sectionKey = add(
        path,
        n > 1 ? `${base}-${String(n)}` : base,
        "excerpt",
        `${path}: ${section.heading}`,
        section.text,
        section.startLine,
        section.endLine,
        undefined,
        { path, heading: section.heading },
      );
      summary.sections++;
      link("part_of", sectionKey, fileKey, path);
      if (n === 1) sectionsBySlug.set(base, sectionKey);
      scan(sectionKey, path, section.text);
    }
  }
  // A relative link to another imported file (or one of its sections) is a `mentions` edge:
  // the link alone does not say whether it means depends-on or see-also.
  const seen = new Set<string>();
  for (const l of fileLinks) {
    const targetFile = l.target === "." ? l.path : l.target;
    const file = fileKeys.get(targetFile);
    if (!file) continue;
    const section = l.anchor ? sectionKeys.get(targetFile)?.get(slugOf(l.anchor)) : undefined;
    const to = section ?? file;
    const own = fileKeys.get(l.path);
    // A section pointing at its own file repeats part_of.
    if (to === l.from || (to === own && l.from !== own)) continue;
    const key = `${l.from}\0${to}`;
    if (seen.has(key)) continue;
    seen.add(key);
    link("mentions", l.from, to, l.path);
  }
  return { nodes, edges, repo, commit, namespace, codeNamespace, repoKey, issueRefs, summary };
}

/** The code sync's active repository node id; docs sync never creates it. */
async function repositoryNodeId(api: ContextApi, snapshot: ReturnType<typeof extractDocs>) {
  const found = (
    await api.all({ namespace: snapshot.codeNamespace, types: "repository" })
  ).nodes.find((n) => n.clientKey === snapshot.repoKey && n.lifecycle === "active");
  if (!found)
    throw new Error("The repository node is missing from the graph; run `cboard sync` first");
  return found.id;
}

/** Reconciles an extracted docs snapshot, linking to the shared repository and mirrored issues. */
export async function runDocsSync(api: ContextApi, snapshot: ReturnType<typeof extractDocs>) {
  const anchors = new Map([[snapshot.repoKey, await repositoryNodeId(api, snapshot)]]);
  const edges = [...snapshot.edges];
  // Issue references link to mirrored issue nodes; numbers not in the graph are skipped.
  if (snapshot.issueRefs.length) {
    const namespace = issuesNamespace(snapshot.repo);
    const mirrored = new Map(
      (await api.all({ namespace, types: "open_issue" })).nodes
        .filter((n) => n.lifecycle === "active")
        .map((n) => [n.clientKey, n.id] as const),
    );
    const seen = new Set<string>();
    for (const ref of snapshot.issueRefs) {
      const to = `${namespace}:#${String(ref.number)}`;
      const id = mirrored.get(to);
      if (!id || seen.has(`${ref.from}\0${to}`)) continue;
      seen.add(`${ref.from}\0${to}`);
      anchors.set(to, id);
      edges.push({
        type: "mentions",
        from: ref.from,
        to,
        provenance: [
          {
            kind: "repo",
            repo: snapshot.repo,
            commit: snapshot.commit,
            path: ref.path,
            startLine: 1,
            endLine: 1,
          },
        ],
        derivation: "extracted",
        properties: {},
      });
    }
  }
  const result = await reconcile(api, { ...snapshot, edges }, snapshot.namespace, true, anchors);
  return { ...result, edges: edges.length };
}

/** `cboard docs sync`: Markdown docs of this repository into the graph. */
export async function docsSync(argv: string[]) {
  const args = options(argv);
  const root = resolve(args.repo ?? process.cwd());
  const { project, token, server } = resolveSync(args, root);
  const snapshot = extractDocs(root, docsConfig(root));
  const result = await runDocsSync(
    new ContextApi(server, project, token, { heads: fileHeadStore() }),
    snapshot,
  );
  console.log(
    JSON.stringify({
      commit: snapshot.commit,
      nodes: snapshot.nodes.length,
      edges: result.edges,
      contributions: result.contributions,
      summary: snapshot.summary,
    }),
  );
}
