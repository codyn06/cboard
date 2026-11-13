// Pure Markdown serialiser for document pages (ADR 0002): one function behind render_view and export.

export interface MarkdownCitation {
  title: string;
  sources: string[];
}
export interface MarkdownPage {
  title: string;
  body: string;
  /** Heading level of the page title: 1 for a lone page, 2 for a page in a document, 3 for a subpage. */
  level: 1 | 2 | 3;
}

const CITE = /\[\[cite:([^\]\s]*)\]\]/g;
const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
const oneLine = (s: string) => s.replace(/\s+/g, " ").trim();

/** Push body headings below the page title (`##` under a level-2 title becomes `###`); fences are left alone. */
function shiftHeadings(body: string, by: number): string {
  if (!by) return body;
  let fenced = false;
  return body
    .split("\n")
    .map((line) => {
      if (/^\s*(```|~~~)/.test(line)) fenced = !fenced;
      if (fenced) return line;
      const m = /^(#{1,6})(\s.*)$/.exec(line);
      return m?.[1] ? "#".repeat(Math.min(6, m[1].length + by)) + (m[2] ?? "") : line;
    })
    .join("\n");
}

/**
 * Pages and their citations as Markdown: `[[cite:id]]` becomes `[^n]` (numbered by first appearance
 * across everything serialised), and a footnote list with title and sources closes the text.
 * `citations` is keyed by lower-case node id; an id missing from it reads "Unavailable node".
 * A document title, when given, is the `#` heading and pages should use level 2 or 3.
 */
export function serialiseDocument(input: {
  title?: string;
  pages: MarkdownPage[];
  citations: ReadonlyMap<string, MarkdownCitation>;
}): string {
  const numbers = new Map<string, number>();
  const body = (text: string) =>
    text.replace(CITE, (_m, token: string) => {
      if (!UUID.test(token)) return "";
      const id = token.toLowerCase();
      let n = numbers.get(id);
      if (!n) numbers.set(id, (n = numbers.size + 1));
      return `[^${String(n)}]`;
    });
  const parts: string[] = [];
  if (input.title) parts.push(`# ${oneLine(input.title)}`);
  for (const page of input.pages)
    parts.push(
      `${"#".repeat(page.level)} ${oneLine(page.title)}`,
      body(shiftHeadings(page.body, page.level - 1)).trim(),
    );
  const notes = [...numbers].map(([id, n]) => {
    const c = input.citations.get(id);
    const sources = c?.sources.length ? ` Sources: ${c.sources.map(oneLine).join("; ")}` : "";
    return `[^${String(n)}]: ${oneLine(c?.title ?? "Unavailable node")}.${sources}`;
  });
  if (notes.length) parts.push(notes.join("\n"));
  return parts.filter(Boolean).join("\n\n") + "\n";
}
