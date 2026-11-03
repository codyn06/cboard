import type { ActivityEntry, Derivation, GraphEdge, GraphNode, Registry } from "../../shared/types";

export class ApiError extends Error {
  constructor(
    public status: number,
    message: string,
  ) {
    super(message);
  }
}

export async function getJson<T>(path: string): Promise<T> {
  const res = await fetch(path, { credentials: "same-origin" });
  if (!res.ok) {
    let msg = "";
    try {
      const body = (await res.json()) as { error?: { message?: string } };
      msg = body.error?.message ?? "";
    } catch {
      /* ignore non-JSON error bodies */
    }
    throw new ApiError(res.status, msg || `Request failed (${String(res.status)})`);
  }
  return (await res.json()) as T;
}

export function friendlyError(e: unknown): string {
  if (e instanceof ApiError) {
    if (e.status === 401) return "Please sign in to view this project.";
    if (e.status === 404) return "This project was not found, or you do not have access to it.";
    if (e.status === 403) return "You do not have access to this.";
    return e.message;
  }
  return "Could not reach the server.";
}

export function fetchRegistry(): Promise<Registry> {
  return getJson<Registry>("/api/registry");
}

export function fetchActivity(projectId: string): Promise<ActivityEntry[]> {
  return getJson<{ activity: ActivityEntry[] }>(
    `/api/projects/${encodeURIComponent(projectId)}/activity`,
  ).then((r) => r.activity);
}

export type DerivationFilter = Derivation | "unspecified";
export const DERIVATIONS: DerivationFilter[] = [
  "extracted",
  "inferred",
  "ambiguous",
  "unspecified",
];

export function derivationOf(n: Pick<GraphNode, "derivation">): DerivationFilter {
  return n.derivation ?? "unspecified";
}

export interface GraphData {
  nodes: Record<string, GraphNode>;
  edges: Record<string, GraphEdge>;
}

export function emptyData(): GraphData {
  return { nodes: {}, edges: {} };
}

/** Upsert nodes and edges into a copy of `data` (nothing is ever removed). */
export function mergeData(data: GraphData, nodes: GraphNode[], edges: GraphEdge[]): GraphData {
  const next: GraphData = { nodes: { ...data.nodes }, edges: { ...data.edges } };
  for (const n of nodes) next.nodes[n.id] = n;
  for (const e of edges) next.edges[e.id] = e;
  return next;
}

export interface Filters {
  hiddenLayers: Set<string>;
  hiddenTypes: Set<string>;
  derivations: Set<DerivationFilter>;
}

export function isNodeVisible(n: GraphNode, f: Filters): boolean {
  return (
    !f.hiddenLayers.has(n.layer) && !f.hiddenTypes.has(n.type) && f.derivations.has(derivationOf(n))
  );
}

export function formatTime(iso: string): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  return d.toLocaleString(undefined, {
    month: "short",
    day: "numeric",
    hour: "2-digit",
    minute: "2-digit",
  });
}

// ---- minimal Markdown ------------------------------------------------------

export type Inline =
  | { t: "text"; v: string }
  | { t: "bold"; v: string }
  | { t: "code"; v: string }
  | { t: "link"; v: string; href: string };

export type Block =
  | { t: "p"; inl: Inline[] }
  | { t: "h"; level: number; inl: Inline[] }
  | { t: "ul"; items: Inline[][] }
  | { t: "ol"; items: Inline[][] };

export function safeHref(href: string): string | null {
  if (/^https?:\/\//i.test(href)) return href;
  if (href.startsWith("#node:")) return href;
  return null;
}

export function parseInline(src: string): Inline[] {
  const out: Inline[] = [];
  const re = /\*\*([^*]+)\*\*|`([^`]+)`|\[([^\]]+)\]\(([^)\s]+)\)/g;
  let last = 0;
  let m: RegExpExecArray | null;
  while ((m = re.exec(src))) {
    if (m.index > last) out.push({ t: "text", v: src.slice(last, m.index) });
    if (m[1] !== undefined) out.push({ t: "bold", v: m[1] });
    else if (m[2] !== undefined) out.push({ t: "code", v: m[2] });
    else if (m[3] !== undefined && m[4] !== undefined) {
      const href = safeHref(m[4]);
      if (href) out.push({ t: "link", v: m[3], href });
      else out.push({ t: "text", v: m[3] });
    }
    last = m.index + m[0].length;
  }
  if (last < src.length) out.push({ t: "text", v: src.slice(last) });
  return out;
}

/** Parse paragraphs, headings, bullet and numbered lists. Output is data; React escapes text. */
export function parseMarkdown(src: string): Block[] {
  const blocks: Block[] = [];
  let para: string[] = [];
  let list: { ordered: boolean; items: Inline[][] } | null = null;
  const flushPara = (): void => {
    if (para.length) blocks.push({ t: "p", inl: parseInline(para.join(" ")) });
    para = [];
  };
  const flushList = (): void => {
    if (list) blocks.push({ t: list.ordered ? "ol" : "ul", items: list.items });
    list = null;
  };
  for (const raw of src.split(/\r?\n/)) {
    const line = raw.trim();
    const h = /^(#{1,6})\s+(.*)$/.exec(line);
    const ul = /^[-*+]\s+(.*)$/.exec(line);
    const ol = /^\d+[.)]\s+(.*)$/.exec(line);
    if (!line) {
      flushPara();
      flushList();
    } else if (h?.[1] !== undefined && h[2] !== undefined) {
      flushPara();
      flushList();
      blocks.push({ t: "h", level: h[1].length, inl: parseInline(h[2]) });
    } else if (ul ?? ol) {
      flushPara();
      const ordered = !!ol;
      if (list && list.ordered !== ordered) flushList();
      list ??= { ordered, items: [] };
      list.items.push(parseInline((ul ?? ol)?.[1] ?? ""));
    } else {
      flushList();
      para.push(line);
    }
  }
  flushPara();
  flushList();
  return blocks;
}
