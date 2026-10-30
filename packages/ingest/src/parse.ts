import type { ParseIssue, SnapshotBlock, SnapshotStructure, Span } from "@cboard/contracts";
import { parse, type DefaultTreeAdapterMap } from "parse5";

type Node = DefaultTreeAdapterMap["node"];
type Element = DefaultTreeAdapterMap["element"];

export const PARSER_VERSION = "cboard-ingest/1 parse5@8.0.1";

export interface ParsedDocument {
  text: string;
  structure: SnapshotStructure;
  issues: ParseIssue[];
}

export class ParseFailure extends Error {
  constructor(message: string) {
    super(message);
    this.name = "ParseFailure";
  }
}

/** Elements whose content is never rendered as text: dropped, never executed (INV-22). */
const ACTIVE = new Set(["script", "style", "noscript", "template", "iframe", "object", "embed"]);
const BLOCKS = new Set([
  "address",
  "article",
  "aside",
  "blockquote",
  "dd",
  "details",
  "div",
  "dl",
  "dt",
  "fieldset",
  "figcaption",
  "figure",
  "footer",
  "form",
  "header",
  "li",
  "main",
  "nav",
  "ol",
  "p",
  "pre",
  "section",
  "summary",
  "ul",
]);
const HEADINGS: Record<string, 1 | 2 | 3 | 4 | 5 | 6> = {
  h1: 1,
  h2: 2,
  h3: 3,
  h4: 4,
  h5: 5,
  h6: 6,
};

/** Decodes bytes as UTF-8; invalid UTF-8 falls back to a guessed legacy encoding and says so. */
export function decodeText(
  bytes: Buffer,
  declared: string | null,
): { text: string; guessed: boolean } {
  const label = declared ?? sniffCharset(bytes) ?? "utf-8";
  const attempt = (name: string, fatal: boolean): string | null => {
    try {
      return new TextDecoder(name, { fatal }).decode(bytes);
    } catch {
      return null;
    }
  };
  const strict = attempt(label, true);
  if (strict !== null) return { text: strict, guessed: false };
  const fallback = attempt("windows-1252", false);
  if (fallback === null) throw new ParseFailure("the content could not be decoded");
  return { text: fallback, guessed: true };
}

function sniffCharset(bytes: Buffer): string | null {
  const head = bytes.subarray(0, 2048).toString("latin1");
  return /<meta[^>]+charset\s*=\s*["']?([a-zA-Z0-9_-]+)/i.exec(head)?.[1] ?? null;
}

function collapse(raw: string): string {
  return raw.replace(/\s+/g, " ").trim();
}

/** Sanitizes text that PostgreSQL text columns cannot hold. */
function clean(raw: string): string {
  return raw.replace(/\0/g, "\ufffd");
}

class Builder {
  text = "";
  blocks: SnapshotBlock[] = [];
  issues: ParseIssue[] = [];
  private inline = "";
  private droppedActive = false;

  private place(body: string): Span {
    if (this.text !== "") this.text += "\n\n";
    const start = this.text.length;
    this.text += body;
    return { start, end: this.text.length };
  }

  appendInline(value: string): void {
    this.inline += value;
  }

  flush(heading: 1 | 2 | 3 | 4 | 5 | 6 | null): void {
    const body = collapse(this.inline);
    this.inline = "";
    if (body === "") return;
    const span = this.place(body);
    this.blocks.push(
      heading === null
        ? { type: "paragraph", ...span }
        : { type: "heading", level: heading, ...span },
    );
  }

  dropActive(): void {
    if (this.droppedActive) return;
    this.droppedActive = true;
    this.issues.push({ code: "active_content_dropped", block_index: null, span: null });
  }

  table(rows: { header: boolean; text: string }[][], uncertain: boolean): void {
    const nonEmpty = rows.filter((r) => r.length > 0);
    if (nonEmpty.length === 0) return;
    const rendered = nonEmpty.map((r) => r.map((c) => c.text).join("\t")).join("\n");
    const span = this.place(rendered);
    let cursor = span.start;
    const outRows = nonEmpty.map((row, r) => {
      const cells = row.map((cell, c) => {
        const start = cursor;
        cursor += cell.text.length + (c < row.length - 1 ? 1 : 0);
        return { header: cell.header, start, end: start + cell.text.length };
      });
      cursor += r < nonEmpty.length - 1 ? 1 : 0;
      return { cells };
    });
    this.blocks.push({ type: "table", rows: outRows, ...span });
    if (uncertain) {
      this.issues.push({
        code: "table_header_uncertain",
        block_index: this.blocks.length - 1,
        span,
      });
    }
  }
}

function isElement(node: Node): node is Element {
  return "tagName" in node;
}

function textOf(node: Node, b: Builder): string {
  if (node.nodeName === "#text" && "value" in node) return node.value;
  if (!isElement(node)) return "";
  if (ACTIVE.has(node.tagName)) {
    b.dropActive();
    return "";
  }
  if (node.tagName === "br") return " ";
  return node.childNodes.map((c) => textOf(c, b)).join("");
}

function collectRows(node: Element, rows: Element[]): void {
  for (const child of node.childNodes) {
    if (!isElement(child)) continue;
    if (child.tagName === "tr") rows.push(child);
    else if (["thead", "tbody", "tfoot"].includes(child.tagName)) collectRows(child, rows);
  }
}

function walk(node: Node, b: Builder): void {
  if (node.nodeName === "#text" && "value" in node) {
    b.appendInline(node.value);
    return;
  }
  if (!isElement(node)) {
    if ("childNodes" in node) for (const c of node.childNodes) walk(c, b);
    return;
  }
  const tag = node.tagName;
  if (ACTIVE.has(tag)) {
    b.dropActive();
    return;
  }
  if (tag === "head") return;
  if (tag === "br") {
    b.appendInline(" ");
    return;
  }
  const level = HEADINGS[tag];
  if (level !== undefined) {
    b.flush(null);
    for (const c of node.childNodes) walk(c, b);
    b.flush(level);
    return;
  }
  if (tag === "table") {
    b.flush(null);
    const trs: Element[] = [];
    collectRows(node, trs);
    const rows = trs.map((tr) =>
      tr.childNodes
        .filter(isElement)
        .filter((c) => c.tagName === "td" || c.tagName === "th")
        .map((cell) => ({ header: cell.tagName === "th", text: collapse(textOf(cell, b)) })),
    );
    const hasHead = node.childNodes.some((c) => isElement(c) && c.tagName === "thead");
    const firstHasTh = (rows[0] ?? []).some((c) => c.header);
    b.table(rows, !hasHead && !firstHasTh);
    return;
  }
  const block = BLOCKS.has(tag);
  if (block) b.flush(null);
  for (const c of node.childNodes) walk(c, b);
  if (block) b.flush(null);
}

/** HTML to text and structure with parse5. Nothing in the document is executed or fetched. */
export function parseHtml(bytes: Buffer, declaredCharset: string | null): ParsedDocument {
  const { text: source, guessed } = decodeText(bytes, declaredCharset);
  const b = new Builder();
  if (guessed) b.issues.push({ code: "encoding_guessed", block_index: null, span: null });
  try {
    walk(parse(clean(source)), b);
    b.flush(null);
  } catch {
    throw new ParseFailure("the HTML could not be parsed");
  }
  if (b.text === "") throw new ParseFailure("the document has no readable text");
  return { text: b.text, structure: { version: 1, blocks: b.blocks }, issues: b.issues };
}

/** Plain text: line endings normalized, paragraphs split on blank lines, offsets into the result. */
export function parsePlainText(bytes: Buffer, declaredCharset: string | null): ParsedDocument {
  const { text: decoded, guessed } = decodeText(bytes, declaredCharset);
  const text = clean(decoded.replace(/\r\n?/g, "\n"));
  const blocks: SnapshotBlock[] = [];
  for (const m of text.matchAll(/\S[\s\S]*?(?=\n[ \t]*\n|\s*$)/g)) {
    blocks.push({ type: "paragraph", start: m.index, end: m.index + m[0].length });
  }
  if (blocks.length === 0) throw new ParseFailure("the document has no readable text");
  const issues: ParseIssue[] = guessed
    ? [{ code: "encoding_guessed", block_index: null, span: null }]
    : [];
  return { text, structure: { version: 1, blocks }, issues };
}
