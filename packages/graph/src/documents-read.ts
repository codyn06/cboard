// Read model for documents (ADR 0002): document tree, one page with resolved citations, staleness.
import type pg from "pg";
import { CORE_DOCUMENTS, parseCitations } from "./documents.js";
import { nodeFrom, type Row } from "./rows.js";
import type { GraphNode, Provenance } from "./types.js";
import { NODE_COLUMNS, visible, visibleNoDocs } from "./visibility.js";

const CORE_TITLES: Record<string, string> = {
  prd: "PRD",
  research: "Research",
  plan: "Plan",
  handoff: "Handoff",
};
/** Upper bound on pages read per project; the convention allows far fewer (8 x 9 per document). */
const PAGE_LIMIT = 500;

/** A cited node as a reader may see it. `available: false` means withdrawn (members only). */
export interface DocumentCitation {
  /** 1-based, in order of first appearance in the page body. */
  number: number;
  nodeId: string;
  title: string;
  type: string | null;
  status: string | null;
  /** Provenance rendered readable: `path:1-9 @ abc1234`, URLs, board elements. */
  sources: string[];
  available: boolean;
}
/** A cited node whose current graph revision is newer than the page's. */
export interface StaleCitation {
  id: string;
  title: string;
  /** createdAt of the cited node's current revision; null when the node is no longer available. */
  revised: string | null;
}
export interface PageRef {
  id: string;
  title: string;
}
export interface DocumentPageSummary extends PageRef {
  order: number;
  overview: boolean;
  stale: boolean;
  /** createdAt of the page's current revision. */
  lastWritten: string;
  graphRevision: number;
  /** Subpages in order; empty for subpages themselves. */
  children: DocumentPageSummary[];
}
export interface DocumentSummary {
  slug: string;
  title: string;
  core: boolean;
  /** Any page stale. */
  stale: boolean;
  /** Latest page write; null for an empty core document. */
  lastWritten: string | null;
  pages: DocumentPageSummary[];
}
export interface DocumentTree {
  revision: number;
  /** True when the project has more pages than one read returns (PAGE_LIMIT); the rest are not listed. */
  truncated: boolean;
  documents: DocumentSummary[];
}
export interface DocumentPageRead {
  revision: number;
  document: { slug: string; title: string };
  page: {
    id: string;
    title: string;
    body: string;
    order: number;
    overview: boolean;
    stale: boolean;
    lastWritten: string;
    graphRevision: number;
  };
  citations: DocumentCitation[];
  stale: StaleCitation[];
  parent: PageRef | null;
  children: PageRef[];
  /** Neighbours in reading order across the whole document. */
  prev: PageRef | null;
  next: PageRef | null;
}

export interface LoadedPage {
  id: string;
  title: string;
  body: string;
  order: number;
  overview: boolean;
  graphRevision: number;
  lastWritten: string;
  parentId: string | null;
  citations: DocumentCitation[];
  stale: StaleCitation[];
}
export interface LoadedDocument {
  slug: string;
  title: string;
  core: boolean;
  /** Reading order: each top-level page followed by its subpages. */
  pages: LoadedPage[];
}

export function readableSource(p: Provenance): string {
  switch (p.kind) {
    case "repo":
      return `${p.path}:${String(p.startLine)}-${String(p.endLine)} @ ${p.commit.slice(0, 7)}`;
    case "url":
      return p.ref;
    case "board_element":
      return `board ${p.boardId}, element ${p.elementId}`;
    default:
      return `${p.kind} ${p.ref}`;
  }
}

const byOrder = (a: LoadedPage, b: LoadedPage) =>
  a.order - b.order || a.title.localeCompare(b.title) || a.id.localeCompare(b.id);

/**
 * Every readable page of a project, grouped into documents. Visibility is the graph's own: the
 * `visible` CTE hides repository-derived and project-context nodes from non-members (readContext
 * false). A page citing a node the reader cannot see is hidden whole for them, so prose never
 * carries what the node would not (product definition section 9); its citation titles are never sent.
 */
export type LoadedDocuments = LoadedDocument[] & { truncated: boolean };

export async function loadDocuments(
  c: pg.PoolClient,
  projectId: string,
  readContext: boolean,
): Promise<LoadedDocuments> {
  const args = [projectId, readContext, false];
  const pageRows = await c.query<Row>(
    visible +
      `SELECT ${NODE_COLUMNS.join(",")} FROM n WHERE type='document_page' ORDER BY id LIMIT ${String(PAGE_LIMIT + 1)}`,
    args,
  );
  const truncated = pageRows.rows.length > PAGE_LIMIT;
  const nodes = pageRows.rows.slice(0, PAGE_LIMIT).map((r) => nodeFrom(r, r.provenance));
  const citedIds = [...new Set(nodes.flatMap((n) => parseCitations(n.body).ids))];
  const cited = new Map<string, GraphNode>();
  if (citedIds.length) {
    const r = await c.query<Row>(
      visibleNoDocs + `SELECT ${NODE_COLUMNS.join(",")} FROM n WHERE id=ANY($4::uuid[])`,
      [...args, citedIds],
    );
    for (const row of r.rows) cited.set(row.id, nodeFrom(row, row.provenance));
  }
  const edges = nodes.length
    ? await c.query<Row>(
        visible +
          "SELECT from_id,to_id FROM e WHERE type='part_of' AND from_id=ANY($4::uuid[]) AND to_id=ANY($4::uuid[])",
        [...args, nodes.map((n) => n.id)],
      )
    : { rows: [] as Row[] };
  const parentOf = new Map(edges.rows.map((e) => [e.from_id, e.to_id]));

  const groups = new Map<string, { pages: LoadedPage[]; title: string | null }>();
  for (const slug of CORE_DOCUMENTS) groups.set(slug, { pages: [], title: null });
  for (const node of nodes) {
    const ids = parseCitations(node.body).ids;
    if (!readContext && ids.some((id) => !cited.has(id))) continue;
    const citations: DocumentCitation[] = [];
    const stale: StaleCitation[] = [];
    ids.forEach((id, i) => {
      const target = cited.get(id);
      citations.push({
        number: i + 1,
        nodeId: id,
        title: target?.title ?? "Unavailable node",
        type: target?.type ?? null,
        status: target?.status ?? null,
        sources: [...new Set((target?.provenance ?? []).map(readableSource))],
        available: !!target,
      });
      if (!target) stale.push({ id, title: "Unavailable node", revised: null });
      else if (target.graphRevision > node.graphRevision)
        stale.push({ id, title: target.title, revised: target.createdAt });
    });
    const props = node.properties;
    const slug = typeof props.document === "string" ? props.document : "";
    if (!slug) continue;
    const group = groups.get(slug) ?? { pages: [], title: null };
    groups.set(slug, group);
    group.pages.push({
      id: node.id,
      title: node.title,
      body: node.body,
      order: typeof props.order === "number" ? props.order : 0,
      overview: props.overview === true,
      graphRevision: node.graphRevision,
      lastWritten: node.createdAt,
      parentId: parentOf.get(node.id) ?? null,
      citations,
      stale,
    });
    if (
      typeof props.documentTitle === "string" &&
      props.documentTitle.trim() &&
      (props.overview === true || !group.title)
    )
      group.title = props.documentTitle.trim();
  }

  const documents: LoadedDocument[] = [];
  for (const [slug, group] of groups) {
    const core = (CORE_DOCUMENTS as readonly string[]).includes(slug);
    if (!core && !group.pages.length) continue;
    // Nesting is one level: a page whose parent is not a top-level page here is top-level itself.
    const ids = new Set(group.pages.map((p) => p.id));
    const parents = new Set(
      group.pages.filter((p) => !p.parentId || !ids.has(p.parentId)).map((p) => p.id),
    );
    const top = group.pages.filter((p) => parents.has(p.id)).sort(byOrder);
    const ordered: LoadedPage[] = [];
    for (const page of top) {
      ordered.push({ ...page, parentId: null });
      ordered.push(...group.pages.filter((p) => p.parentId === page.id).sort(byOrder));
    }
    // Pages nested deeper than one level still read: after everything else, in order.
    const placed = new Set(ordered.map((p) => p.id));
    ordered.push(...group.pages.filter((p) => !placed.has(p.id)).sort(byOrder));
    documents.push({ slug, title: CORE_TITLES[slug] ?? group.title ?? slug, core, pages: ordered });
  }
  const rank = (d: LoadedDocument) => (d.core ? CORE_DOCUMENTS.indexOf(d.slug as never) : 99);
  documents.sort((a, b) => rank(a) - rank(b) || a.title.localeCompare(b.title));
  return Object.assign(documents, { truncated });
}

const ref = (p: LoadedPage): PageRef => ({ id: p.id, title: p.title });

function summary(p: LoadedPage, children: DocumentPageSummary[]): DocumentPageSummary {
  return {
    id: p.id,
    title: p.title,
    order: p.order,
    overview: p.overview,
    stale: p.stale.length > 0,
    lastWritten: p.lastWritten,
    graphRevision: p.graphRevision,
    children,
  };
}

export function documentTreeOf(documents: LoadedDocuments, revision: number): DocumentTree {
  return {
    revision,
    truncated: documents.truncated,
    documents: documents.map((d) => {
      const pages = d.pages
        .filter((p) => !p.parentId)
        .map((p) =>
          summary(
            p,
            d.pages.filter((c) => c.parentId === p.id).map((c) => summary(c, [])),
          ),
        );
      // Deeper pages (flattened by loadDocuments) keep their place as top-level entries.
      const nested = new Set(pages.flatMap((p) => [p.id, ...p.children.map((c) => c.id)]));
      for (const p of d.pages) if (!nested.has(p.id)) pages.push(summary(p, []));
      return {
        slug: d.slug,
        title: d.title,
        core: d.core,
        stale: d.pages.some((p) => p.stale.length > 0),
        lastWritten:
          d.pages
            .map((p) => p.lastWritten)
            .sort()
            .at(-1) ?? null,
        pages,
      };
    }),
  };
}

export function documentPageOf(
  documents: LoadedDocument[],
  slug: string,
  pageId: string,
  revision: number,
): DocumentPageRead | null {
  const doc = documents.find((d) => d.slug === slug);
  const i = doc ? doc.pages.findIndex((p) => p.id === pageId) : -1;
  const page = doc?.pages[i];
  if (!doc || !page) return null;
  const parent = page.parentId ? doc.pages.find((p) => p.id === page.parentId) : undefined;
  const prev = doc.pages[i - 1];
  const next = doc.pages[i + 1];
  return {
    revision,
    document: { slug: doc.slug, title: doc.title },
    page: {
      id: page.id,
      title: page.title,
      body: page.body,
      order: page.order,
      overview: page.overview,
      stale: page.stale.length > 0,
      lastWritten: page.lastWritten,
      graphRevision: page.graphRevision,
    },
    citations: page.citations,
    stale: page.stale,
    parent: parent ? ref(parent) : null,
    children: doc.pages.filter((p) => p.parentId === page.id).map(ref),
    prev: prev ? ref(prev) : null,
    next: next ? ref(next) : null,
  };
}
