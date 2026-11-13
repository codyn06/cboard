// Pure rules for `document_page` nodes (ADR 0002, docs/agents/document-convention.md).

export const CORE_DOCUMENTS = ["prd", "research", "plan", "handoff"] as const;
/** At most this many top-level pages per document and subpages per page (warning, not rejection). */
export const MAX_PAGES = 8;

const CITE = /\[\[cite:([^\]\s]*)\]\]/g;
const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

/**
 * Citations in a page body: `[[cite:<node-uuid>]]`. Ids come back lower-cased, de-duplicated, in
 * order of first use. `malformed` lists tokens that are not UUIDs (a node created in the same
 * contribution has no UUID yet, so it cannot be cited until a later revision of the page).
 */
export function parseCitations(body: string): { ids: string[]; malformed: string[] } {
  const ids: string[] = [];
  const malformed: string[] = [];
  for (const m of body.matchAll(CITE)) {
    const token = m[1] ?? "";
    if (!UUID.test(token)) malformed.push(token);
    else if (!ids.includes(token.toLowerCase())) ids.push(token.toLowerCase());
  }
  return { ids, malformed };
}

/**
 * Plain prose paragraphs (blank-line separated) with no citation. Headings, lists, tables, block
 * quotes and fenced code are not factual paragraphs and are skipped; a paragraph counts as cited
 * when it contains a citation anywhere. Returns each offender's 1-based paragraph number and its
 * first words, for the warning text.
 */
export function uncitedParagraphs(body: string): { index: number; text: string }[] {
  const out: { index: number; text: string }[] = [];
  let fenced = false;
  let current: string[] = [];
  let index = 0;
  const flush = () => {
    const text = current.join(" ").trim();
    current = [];
    if (!text) return;
    index++;
    if (/^(#{1,6}\s|[-*+]\s|\d+[.)]\s|\||>)/.test(text)) return;
    if (!new RegExp(CITE.source).test(text)) out.push({ index, text: text.slice(0, 60) });
  };
  for (const line of body.split(/\r?\n/)) {
    if (/^\s*(```|~~~)/.test(line)) {
      if (!fenced) flush();
      fenced = !fenced;
      continue;
    }
    if (fenced) continue;
    if (!line.trim()) flush();
    else current.push(line.trim());
  }
  flush();
  return out;
}

/** Property problems for a page, as messages (empty when valid). */
export function documentPageProblems(properties: Record<string, unknown>): string[] {
  const problems: string[] = [];
  const { document, documentTitle, order, overview } = properties;
  if (typeof document !== "string" || !/^[a-z0-9-]+$/.test(document))
    problems.push("properties.document must be a slug matching [a-z0-9-]+.");
  else if (
    !(CORE_DOCUMENTS as readonly string[]).includes(document) &&
    !(typeof documentTitle === "string" && documentTitle.trim())
  )
    problems.push(
      "properties.documentTitle is required unless document is prd, research, plan or handoff.",
    );
  if (documentTitle !== undefined && (typeof documentTitle !== "string" || !documentTitle.trim()))
    problems.push("properties.documentTitle must be a non-empty string.");
  if (typeof order !== "number" || !Number.isInteger(order))
    problems.push("properties.order must be an integer.");
  if (overview !== undefined && typeof overview !== "boolean")
    problems.push("properties.overview must be a boolean.");
  return problems;
}
