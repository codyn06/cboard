import { serialiseDocument, type MarkdownCitation } from "./documents-markdown.js";
import type { LoadedPage } from "./documents-read.js";
import type { GraphReader, GraphPrincipal } from "./read.js";
import { GraphError } from "./types.js";
import { renderView } from "./views.js";

const CORE = ["prd", "research", "plan", "handoff"] as const;
/** Same cap as the generated listing (views.ts). */
const MAX_BYTES = 65000;
export const NO_DOCUMENT_NOTE = "No written document yet; showing the raw graph listing.";

type Core = (typeof CORE)[number];
const isCore = (view: string): view is Core => (CORE as readonly string[]).includes(view);

function chunk(title: string, pages: LoadedPage[]): string {
  const citations = new Map<string, MarkdownCitation>();
  for (const p of pages)
    for (const c of p.citations) citations.set(c.nodeId, { title: c.title, sources: c.sources });
  return serialiseDocument({
    title,
    citations,
    pages: pages.map((p) => ({
      title: p.title,
      body: p.body,
      level: p.parentId ? 3 : 2,
    })),
  });
}

/**
 * `render_view` for any document slug. Written pages come back as one Markdown document, paged by
 * page like the listing is paged by node (`cursor` = id of the first page to include); with no
 * written pages a core document falls back to the generated listing behind a one-line note.
 */
export async function renderDocument(
  reader: GraphReader,
  principal: GraphPrincipal,
  projectId: string,
  slug: string,
  cursor?: string,
): Promise<{ markdown: string; truncated: boolean; nextCursor?: string; revision: number }> {
  if (!/^[a-z0-9-]+$/.test(slug)) throw new GraphError(400, "invalid_view", "Unknown view");
  const { revision, document } = await reader.documentPages(principal, projectId, slug);
  if (!document) {
    if (!isCore(slug)) throw new GraphError(404, "not_found", "Document not found");
    const raw = await renderView(reader, principal, projectId, slug, cursor);
    return { ...raw, markdown: `${NO_DOCUMENT_NOTE}\n\n${raw.markdown}` };
  }
  const start = cursor ? document.pages.findIndex((p) => p.id === cursor) : 0;
  if (start < 0)
    throw new GraphError(400, "invalid_cursor", "Cursor is not a page of this document");
  let end = start + 1;
  while (
    end < document.pages.length &&
    Buffer.byteLength(chunk(document.title, document.pages.slice(start, end + 1)), "utf8") <=
      MAX_BYTES
  )
    end++;
  let markdown = chunk(document.title, document.pages.slice(start, end));
  let truncated = end < document.pages.length;
  if (Buffer.byteLength(markdown, "utf8") > MAX_BYTES) {
    // A single page with its footnotes over the cap: cut the text, never a UTF-16 pair.
    markdown = Buffer.from(markdown, "utf8")
      .subarray(0, MAX_BYTES)
      .toString("utf8")
      .replace(/�$/, "");
    markdown += "\n\n[Page truncated; read it through the documents API.]\n";
    truncated = end < document.pages.length;
  }
  const next = document.pages[end];
  if (truncated && next) markdown += "\n[Document truncated; continue with nextCursor.]\n";
  return {
    markdown,
    truncated,
    ...(truncated && next ? { nextCursor: next.id } : {}),
    revision,
  };
}
