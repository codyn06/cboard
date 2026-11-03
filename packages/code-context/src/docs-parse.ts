// Deterministic (no AI) parsers that turn cboard's own Markdown docs into graph nodes and edges for the
// prototype registry. Pure functions: no I/O, no network, no clock. Used by scripts/import-docs.ts.
//
// Only node types and relations that exist in the prototype registry (server/graph.ts) are emitted. When
// the docs need something the registry lacks, the closest existing type is used and the substitution is
// recorded in `mismatches` (evidence for a later write-up); the registry itself is never changed.

export interface DocFile {
  /** Repo-relative POSIX path, for example "docs/plans/local-milestone.md". */
  path: string;
  text: string;
}

export interface ParsedNode {
  /** Stable client key, for example "doc:docs/plans/local-milestone.md#T6". */
  key: string;
  type: string;
  title: string;
  body: string;
  status?: string;
  path: string;
  /** 1-based inclusive line range in `path`. */
  startLine: number;
  endLine: number;
}

export interface ParsedEdge {
  type: string;
  /** Client keys of the endpoint nodes. */
  from: string;
  to: string;
  path: string;
  line: number;
}

export interface Mismatch {
  wanted: string;
  used: string;
  reason: string;
  count: number;
}

export interface ParsedDocs {
  nodes: ParsedNode[];
  edges: ParsedEdge[];
  mismatches: Mismatch[];
  notes: string[];
}

export const MAX_BODY_BYTES = 8192; // mirrors server/graph.ts MAX_BODY_BYTES (the client must not import server code)

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------

const TAG_RE = /\[(Req|Choice|Deferred|Impl|Open)\b[^\]]*\]/g;

export function splitLines(text: string): string[] {
  return text.split(/\r?\n/);
}

export function stripMd(s: string): string {
  return s
    .replace(/\*\*/g, "")
    .replace(/`/g, "")
    .replace(/\[([^\]]+)\]\([^)]*\)/g, "$1")
    .replace(/\s+/g, " ")
    .trim();
}

export function slug(s: string): string {
  return stripMd(s)
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "")
    .slice(0, 48)
    .replace(/-+$/, "");
}

function truncWords(s: string, max: number): string {
  if (s.length <= max) return s;
  const cut = s.slice(0, max);
  const sp = cut.lastIndexOf(" ");
  return `${(sp > max / 2 ? cut.slice(0, sp) : cut).replace(/[\s,;:(-]+$/, "")}…`;
}

function truncBytes(s: string, max: number): { text: string; cut: boolean } {
  if (Buffer.byteLength(s, "utf8") <= max) return { text: s, cut: false };
  const marker = "\n\n[truncated: body exceeds MAX_BODY_BYTES]";
  let t = s;
  while (Buffer.byteLength(t + marker, "utf8") > max) t = t.slice(0, Math.floor(t.length * 0.95));
  return { text: t + marker, cut: true };
}

function tagsOf(s: string): string[] {
  return [...s.matchAll(TAG_RE)].map((m) => (m[1] ?? "").toLowerCase());
}

/** First segment of a text, used as a short title when no bold lead exists. */
function leadOf(text: string): string {
  const bold = /^\*\*(.+?)\*\*/.exec(text);
  if (bold?.[1]) {
    const inner = stripMd(bold[1]).replace(/[.:]+$/, "");
    if (inner && !/^\[?(Req|Choice|Deferred|Impl|Open)/.test(inner)) return inner;
  }
  const plain = stripMd(text.replace(TAG_RE, ""));
  const seg = /^(.+?)(?::\s|;\s|\.\s|$)/.exec(plain)?.[1] ?? plain;
  return truncWords(seg.trim(), 64);
}

class Collector {
  readonly nodes: ParsedNode[] = [];
  readonly edges: ParsedEdge[] = [];
  readonly notes: string[] = [];
  private readonly titles = new Set<string>();
  private readonly keys = new Set<string>();
  private readonly mm = new Map<string, Mismatch>();
  private readonly edgeKeys = new Set<string>();
  private readonly byKey = new Map<string, ParsedNode>();

  mismatch(wanted: string, used: string, reason: string): void {
    const k = `${wanted}>${used}>${reason}`;
    const m = this.mm.get(k);
    if (m) m.count++;
    else this.mm.set(k, { wanted, used, reason, count: 1 });
  }

  add(n: ParsedNode): ParsedNode {
    let title = n.title;
    let i = 2;
    const norm = (t: string): string => `${n.type}|${t.toLowerCase().replace(/[^a-z0-9]+/g, " ")}`;
    while (this.titles.has(norm(title))) title = `${n.title} (${String(i++)})`;
    this.titles.add(norm(title));
    let key = n.key;
    let j = 2;
    while (this.keys.has(key)) key = `${n.key}-${String(j++)}`;
    this.keys.add(key);
    const body = truncBytes(n.body, MAX_BODY_BYTES);
    if (body.cut)
      this.mismatch(
        "body larger than MAX_BODY_BYTES",
        "truncated body",
        `no way to attach a long document section; body cut at ${String(MAX_BODY_BYTES)} bytes`,
      );
    const out = { ...n, key, title, body: body.text };
    this.nodes.push(out);
    this.byKey.set(key, out);
    return out;
  }

  get(key: string): ParsedNode | undefined {
    return this.byKey.get(key);
  }

  edge(e: ParsedEdge): void {
    if (e.from === e.to) return;
    const k = `${e.type}|${e.from}|${e.to}`;
    if (this.edgeKeys.has(k)) return;
    this.edgeKeys.add(k);
    this.edges.push(e);
  }

  hasEdgeBetween(a: string, b: string): boolean {
    for (const k of this.edgeKeys) {
      const [, f, t] = k.split("|");
      if ((f === a && t === b) || (f === b && t === a)) return true;
    }
    return false;
  }

  result(): ParsedDocs {
    return {
      nodes: this.nodes,
      edges: this.edges,
      mismatches: [...this.mm.values()],
      notes: this.notes,
    };
  }
}

// ---------------------------------------------------------------------------
// Unit splitter: top-level bullets, numbered items, table rows and paragraphs
// ---------------------------------------------------------------------------

export interface Unit {
  kind: "bullet" | "number" | "para" | "row";
  /** Leading number of a numbered item. */
  num?: string;
  /** 0-based inclusive line indexes. */
  start: number;
  end: number;
  lines: string[];
  /** Header cells when `kind` is "row". */
  headers?: string[];
}

const isSeparator = (l: string): boolean => /^\|[\s:|-]+\|\s*$/.test(l);

export function splitCells(line: string): string[] {
  return line
    .trim()
    .replace(/^\|/, "")
    .replace(/\|$/, "")
    .split("|")
    .map((c) => c.trim());
}

export function splitUnits(lines: string[], from: number, to: number): Unit[] {
  const units: Unit[] = [];
  let cur: Unit | undefined;
  let blanks: string[] = [];
  let headers: string[] | undefined;
  const close = (): void => {
    if (cur) units.push(cur);
    cur = undefined;
    blanks = [];
  };
  for (let i = from; i < to; i++) {
    const line = lines[i] ?? "";
    if (line.trim() === "") {
      blanks.push(line);
      continue;
    }
    const pending = blanks;
    blanks = [];
    if (/^#{1,6}\s/.test(line)) {
      close();
      continue;
    }
    if (line.startsWith("|")) {
      close();
      if (isSeparator(line)) continue;
      if (isSeparator(lines[i + 1] ?? "")) {
        headers = splitCells(line);
        continue;
      }
      units.push({ kind: "row", start: i, end: i, lines: [line], ...(headers ? { headers } : {}) });
      continue;
    }
    headers = undefined;
    const bullet = /^- /.test(line);
    const number = /^(\d+)\. /.exec(line);
    if (bullet || number) {
      close();
      cur = {
        kind: bullet ? "bullet" : "number",
        ...(number?.[1] ? { num: number[1] } : {}),
        start: i,
        end: i,
        lines: [line],
      };
      continue;
    }
    const indented = /^\s/.test(line);
    if (cur && (indented || pending.length === 0)) {
      cur.lines.push(...pending, line);
      cur.end = i;
      continue;
    }
    close();
    cur = { kind: "para", start: i, end: i, lines: [line] };
  }
  close();
  return units;
}

export function unitText(u: Unit): string {
  const [first = "", ...rest] = u.lines;
  const head =
    u.kind === "bullet"
      ? first.replace(/^- /, "")
      : u.kind === "number"
        ? first.replace(/^\d+\. /, "")
        : first;
  return [head, ...rest.map((l) => l.replace(/^ {1,2}/, ""))].join("\n").trim();
}

// ---------------------------------------------------------------------------
// docs/product-definition.md
// ---------------------------------------------------------------------------

interface Section {
  level: number;
  num: string;
  title: string;
  tag: string | undefined;
  start: number;
  end: number;
}

function sectionsOf(lines: string[]): Section[] {
  const out: Section[] = [];
  lines.forEach((l, i) => {
    const m = /^(#{2,3}) (\d+(?:\.\d+)?)\.? (.*)$/.exec(l);
    if (m?.[2] && m[3] !== undefined)
      out.push({
        level: (m[1] ?? "").length,
        num: m[2],
        title: m[3],
        tag: tagsOf(m[3])[0],
        start: i,
        end: lines.length,
      });
  });
  out.forEach((s, i) => {
    const next = out[i + 1];
    if (next) s.end = next.start;
    // A level-3 heading inherits its level-2 parent's tag.
    if (s.level === 3 && !s.tag) {
      const parent = [...out.slice(0, i)].reverse().find((p) => p.level === 2);
      s.tag = parent?.tag;
    }
  });
  return out;
}

function parseProductDefinition(c: Collector, file: DocFile): void {
  const lines = splitLines(file.text);
  for (const sec of sectionsOf(lines)) {
    const top = Number(sec.num.split(".")[0]);
    const units = splitUnits(lines, sec.start + 1, sec.end);
    if (top === 11) {
      for (const u of units) {
        if (u.kind !== "number" || !u.num) continue;
        const text = unitText(u);
        const own = text.replace(/^\[(?:Open[^\]]*)\]\s*/, "").replace(/^\(D-\d+\)\s*/, "");
        c.add({
          key: `doc:${file.path}#open-${u.num}`,
          type: "open_issue",
          title: `OD-${u.num} ${leadOfOpen(own)}`,
          body: text,
          status: /^\[Resolved\b/i.test(text) ? "resolved" : "open",
          path: file.path,
          startLine: u.start + 1,
          endLine: u.end + 1,
        });
      }
      continue;
    }
    if (top < 2 || top > 9) continue;
    for (const u of units) {
      const text = unitText(u);
      const own = tagsOf(text);
      let inheritedTag: string | undefined;
      if (own.length === 0) {
        if (!sec.tag) continue;
        // Plain paragraphs only inherit a heading tag when they are substantial prose.
        if (u.kind === "para" && text.length < 120) continue;
        inheritedTag = sec.tag;
      }
      const tag = own[0] ?? inheritedTag ?? "req";
      let title: string;
      let body = text;
      if (u.kind === "row") {
        const cells = splitCells(u.lines[0] ?? "");
        title = `§${sec.num} ${truncWords(stripMd(cells[0] ?? ""), 64)}`;
        body = cells
          .map((cell, i) => `${u.headers?.[i] ?? `col ${String(i + 1)}`}: ${cell}`)
          .join("\n");
      } else if (u.kind === "number") {
        title = `§${sec.num} Rule ${u.num ?? ""}: ${leadOf(text)}`;
      } else {
        title = `§${sec.num} ${leadOf(text)}`;
      }
      if (inheritedTag) body += `\n\n(tag ${inheritedTag} inherited from the section heading)`;
      c.add({
        key: `doc:${file.path}#s${sec.num}-${slug(title.replace(/^§[\d.]+ /, ""))}`,
        type: "requirement",
        title,
        body,
        status: tag,
        path: file.path,
        startLine: u.start + 1,
        endLine: u.end + 1,
      });
    }
  }
}

function leadOfOpen(text: string): string {
  return truncWords(
    stripMd(text.replace(TAG_RE, "").replace(/^\(D-\d+\)\s*/, "")).split(/;|\.\s/)[0] ?? "",
    64,
  );
}

// ---------------------------------------------------------------------------
// docs/decisions/product-redefinition-2026-11-02.md
// ---------------------------------------------------------------------------

const ORDINALS = "First|Second|Third|Fourth|Fifth|Sixth|Seventh|Eighth";

function parseDecisions(c: Collector, file: DocFile): void {
  const lines = splitLines(file.text);
  let round = "First round (initial answers)";
  let headers: string[] = [];
  lines.forEach((line, i) => {
    const r = new RegExp(`^(${ORDINALS}) round\\b[^:.]*`).exec(line);
    if (r) round = r[0].trim();
    if (!line.startsWith("|")) return;
    const cells = splitCells(line);
    if (!/^\d+$/.test(cells[0] ?? "")) {
      if (!isSeparator(line) && isSeparator(lines[i + 1] ?? "")) headers = cells;
      return;
    }
    const n = cells[0] ?? "";
    const rest = [cells[1] ?? "", cells[2] ?? "", cells.slice(3).join(" | ")];
    const body = [
      `Round: ${round}`,
      ...rest.map((cell, k) => `${headers[k + 1] ?? `col ${String(k + 2)}`}: ${cell}`),
    ].join("\n");
    c.add({
      key: `doc:${file.path}#D-${n}`,
      type: "decision",
      title: `D-${n} ${truncWords(stripMd(rest[0] ?? ""), 70)}`,
      body,
      status: "decided",
      path: file.path,
      startLine: i + 1,
      endLine: i + 1,
    });
  });
  c.mismatch(
    "decision options/rationale fields and partial supersession",
    "decision body text + qualifies/supersedes edge",
    "Decision nodes have no options/answer/consequence fields; supersession is whole-node, but D-10/D-6 are superseded only for graph/documents",
  );
}

const AMEND_RE =
  /\b(amends|amended by|extends|extended by|refines|refined by|supersedes|superseded by|reverses|reversed by)\b([^.|\n]{0,200})/gi;

export function dRefs(s: string): number[] {
  const out: number[] = [];
  for (const m of s.matchAll(/\bD-(\d+)(?:\s*\.\.\s*D-(\d+))?/g)) {
    const a = Number(m[1]);
    const b = m[2] ? Number(m[2]) : a;
    for (let k = a; k <= Math.max(a, b); k++) out.push(k);
  }
  return out;
}

export function tRefs(s: string): string[] {
  return [...s.matchAll(/\bT(\d+[bc]?)\b/g)].map((m) => `T${m[1] ?? ""}`);
}

function decisionRelations(c: Collector, file: DocFile): void {
  const dKey = (n: number): string => `doc:${file.path}#D-${String(n)}`;
  for (const node of c.nodes) {
    if (node.type !== "decision" || node.path !== file.path) continue;
    const self = /^D-(\d+)/.exec(node.title)?.[1];
    if (!self) continue;
    for (const m of node.body.matchAll(AMEND_RE)) {
      const verb = (m[1] ?? "").toLowerCase();
      const type = /supersede|revers/.test(verb) ? "supersedes" : "qualifies";
      const passive = verb.endsWith(" by");
      for (const n of dRefs(m[2] ?? "")) {
        if (n === Number(self) || !c.get(dKey(n))) continue;
        c.edge({
          type,
          from: passive ? dKey(n) : dKey(Number(self)),
          to: passive ? dKey(Number(self)) : dKey(n),
          path: node.path,
          line: node.startLine,
        });
      }
    }
  }
}

// ---------------------------------------------------------------------------
// docs/plans/local-milestone.md
// ---------------------------------------------------------------------------

function sentenceAfter(text: string, label: string): string | undefined {
  const at = text.indexOf(label);
  if (at < 0) return undefined;
  let depth = 0;
  const from = at + label.length;
  for (let i = from; i < text.length; i++) {
    const ch = text[i];
    if (ch === "(") depth++;
    else if (ch === ")") depth = Math.max(0, depth - 1);
    else if (ch === "." && depth === 0 && /\s|$/.test(text[i + 1] ?? " "))
      return text.slice(from, i);
  }
  return text.slice(from);
}

function expandRows(list: string, rowKeys: Set<string>): { rows: string[]; ambiguous: string[] } {
  const rows: string[] = [];
  const ambiguous: string[] = [];
  for (const tok of list.split(/,|\band\b/)) {
    const m = /^\s*(\d+[a-d]?)(?:\s*[–-]\s*(\d+[a-d]?))?\s*$/.exec(tok);
    if (!m?.[1]) continue;
    const a = m[1];
    const b = m[2];
    if (!b) {
      rows.push(a);
      continue;
    }
    const lo = Number.parseInt(a, 10);
    const hi = Number.parseInt(b, 10);
    for (let k = lo; k <= hi; k++) rows.push(String(k));
    for (const key of rowKeys)
      if (
        /^\d+[a-d]$/.test(key) &&
        Number.parseInt(key, 10) >= lo &&
        Number.parseInt(key, 10) <= hi
      )
        ambiguous.push(key);
  }
  return { rows, ambiguous };
}

function parsePlan(c: Collector, file: DocFile): void {
  const lines = splitLines(file.text);
  const heads: { i: number; level: number; text: string }[] = [];
  lines.forEach((l, i) => {
    const m = /^(#{1,6}) (.*)$/.exec(l);
    if (m) heads.push({ i, level: (m[1] ?? "").length, text: m[2] ?? "" });
  });
  const sectionEnd = (i: number): number => heads.find((h) => h.i > i)?.i ?? lines.length;

  // Tasks
  const tasks: { id: string; node: ParsedNode; text: string }[] = [];
  const taskStarts = lines
    .map((l, i) => ({ i, m: /^\*\*(T\d+[bc]?)\.\s+(.+?)\*\*/.exec(l) }))
    .filter((x): x is { i: number; m: RegExpExecArray } => x.m !== null);
  for (const [k, t] of taskStarts.entries()) {
    let end = Math.min(taskStarts[k + 1]?.i ?? lines.length, sectionEnd(t.i));
    while (end > t.i + 1 && (lines[end - 1] ?? "").trim() === "") end--;
    const id = t.m[1] ?? "";
    const name = stripMd(t.m[2] ?? "")
      .replace(/\s+—\s+DEFERRED.*$/, "")
      .replace(/\.$/, "");
    const deferred = /DEFERRED/.test(t.m[2] ?? "");
    const wave = [...heads].reverse().find((h) => h.i < t.i && /^Wave\b/.test(h.text))?.text;
    const text = lines.slice(t.i, end).join("\n");
    const node = c.add({
      key: `doc:${file.path}#${id}`,
      type: "task",
      title: `${id} ${name}`,
      body: wave ? `${text}\n\nWave: ${wave}` : text,
      status: deferred ? "deferred" : "planned",
      path: file.path,
      startLine: t.i + 1,
      endLine: end,
    });
    tasks.push({ id, node, text: text.replace(/\s+/g, " ") });
  }

  // Acceptance rows (section 3 table)
  const rowKeys = new Set<string>();
  const accStart = heads.find((h) => /^3\./.test(h.text));
  if (accStart) {
    for (const u of splitUnits(lines, accStart.i + 1, sectionEnd(accStart.i))) {
      if (u.kind !== "row") continue;
      const cells = splitCells(u.lines[0] ?? "");
      const id = cells[0] ?? "";
      if (!/^\d+[a-d]?$/.test(id)) continue;
      const test = cells.slice(1, -1).join(" | ");
      const kind = cells[cells.length - 1] ?? "";
      rowKeys.add(id);
      c.mismatch(
        "acceptance_test",
        "requirement",
        "registry has no acceptance-test node type (nor 'verifies' relation); acceptance rows stored as requirements with status planned/deferred",
      );
      c.add({
        key: `doc:${file.path}#AT-${id}`,
        type: "requirement",
        title: `AT-${id} ${truncWords(stripMd(test), 60)}`,
        body: `${test}\nTest type: ${kind}`,
        status: /^DEFERRED/.test(test) ? "deferred" : "planned",
        path: file.path,
        startLine: u.start + 1,
        endLine: u.end + 1,
      });
    }
  }

  // depends_on and section-3 row citations
  for (const t of tasks) {
    const deps = sentenceAfter(t.text, "Deps:");
    if (deps) {
      for (const d of new Set(tRefs(deps))) {
        const to = `doc:${file.path}#${d}`;
        if (c.get(to) && d !== t.id)
          c.edge({
            type: "depends_on",
            from: t.node.key,
            to,
            path: file.path,
            line: t.node.endLine,
          });
      }
    }
    for (const m of t.text.matchAll(/section 3 rows?\s+([0-9][0-9a-d\s,–-]*)/g)) {
      const { rows, ambiguous } = expandRows(m[1] ?? "", rowKeys);
      for (const r of rows) {
        const to = `doc:${file.path}#AT-${r}`;
        if (c.get(to))
          c.edge({
            type: "references",
            from: t.node.key,
            to,
            path: file.path,
            line: t.node.startLine,
          });
      }
      if (ambiguous.length)
        c.notes.push(
          `${t.id}: "rows ${(m[1] ?? "").trim()}" is a numeric range; lettered rows ${ambiguous.join(", ")} lie inside it but were NOT linked (ambiguous).`,
        );
    }
  }

  // Risks (section 7)
  const riskStart = heads.find((h) => /^7\./.test(h.text));
  if (riskStart) {
    let n = 0;
    for (const u of splitUnits(lines, riskStart.i + 1, sectionEnd(riskStart.i))) {
      if (u.kind !== "bullet") continue;
      n++;
      const text = unitText(u);
      c.add({
        key: `doc:${file.path}#risk-${String(n)}`,
        type: "risk",
        title: `Risk: ${truncWords(stripMd(text).split(/[;.]\s/)[0] ?? text, 64)}`,
        body: text,
        status: "open",
        path: file.path,
        startLine: u.start + 1,
        endLine: u.end + 1,
      });
    }
  }
}

// ---------------------------------------------------------------------------
// docs/research/*.md
// ---------------------------------------------------------------------------

function firstSentence(text: string): string {
  const plain = stripMd(text);
  const m = /^(.+?[.!?])(\s|$)/.exec(plain);
  return m?.[1] ?? plain;
}

function claimTitle(text: string): string {
  const bold = /^\*\*(.+?)\*\*[:.]?\s*(.*)$/s.exec(text);
  const label = bold?.[1] ? stripMd(bold[1]).replace(/[.:]+$/, "") : "";
  const t =
    bold?.[2] && label.length <= 40 ? `${label}: ${firstSentence(bold[2])}` : firstSentence(text);
  return truncWords(t.replace(/:\s+(?=[,(])/g, " ").replace(/\s+,/g, ","), 110);
}

function parseResearch(c: Collector, file: DocFile): void {
  const lines = splitLines(file.text);
  const short = (file.path.split("/").pop() ?? file.path).replace(/\.md$/, "");
  const h1 = lines.findIndex((l) => /^# /.test(l));
  const firstH2 = lines.findIndex((l) => /^## /.test(l));
  const title = stripMd((lines[h1] ?? file.path).replace(/^# /, ""));
  const introEnd = firstH2 > 0 ? firstH2 : Math.min(lines.length, 20);
  const intro = lines
    .slice(h1 + 1, introEnd)
    .join("\n")
    .trim();
  const source = c.add({
    key: `doc:${file.path}#source`,
    type: "source",
    title,
    body: intro,
    status: "recorded",
    path: file.path,
    startLine: Math.max(h1, 0) + 1,
    endLine: introEnd,
  });
  c.mismatch(
    "document / section node",
    "source (one per file)",
    "registry has no document or section type; each research file is a Source and individual sections cannot be targets",
  );

  const candidates: { u: Unit; text: string }[] = [];
  const seen = new Set<number>();
  // (a) top-level items of the first (Summary) section, at most 6
  if (firstH2 >= 0) {
    const secEnd = lines.findIndex((l, i) => i > firstH2 && /^## /.test(l));
    let taken = 0;
    for (const u of splitUnits(lines, firstH2 + 1, secEnd < 0 ? lines.length : secEnd)) {
      if ((u.kind !== "bullet" && u.kind !== "number") || taken >= 6) continue;
      const text = unitText(u);
      if (text.length < 40) continue;
      candidates.push({ u, text });
      seen.add(u.start);
      taken++;
    }
  }
  // (b) explicit Recommendation lines anywhere, at most 4
  let recs = 0;
  for (const u of splitUnits(lines, 0, lines.length)) {
    if (recs >= 4 || seen.has(u.start) || u.kind === "row") continue;
    const text = unitText(u);
    if (!/^(\*\*Recommendation\b|Recommendation:)/.test(text) || text.length < 40) continue;
    if (/a proposal, not a fact/.test(text)) continue; // the label legend, not a finding
    candidates.push({ u, text });
    recs++;
  }
  for (const { u, text } of candidates) {
    const claim = c.add({
      key: `doc:${file.path}#claim-${slug(claimTitle(text))}`,
      type: "claim",
      title: `[${short}] ${claimTitle(text)}`,
      body: text,
      status: "recorded",
      path: file.path,
      startLine: u.start + 1,
      endLine: u.end + 1,
    });
    c.edge({
      type: "derived_from",
      from: claim.key,
      to: source.key,
      path: file.path,
      line: u.start + 1,
    });
  }
}

// ---------------------------------------------------------------------------
// docs/invariants.md
// ---------------------------------------------------------------------------

const INVARIANTS = "docs/invariants.md";
const CURRENT_INVARIANT_SECTION = /^## Implications of the 2026-11-02 product definition/;

export function invRefs(s: string): string[] {
  return [...s.matchAll(/\bINV-(\d+)\b/g)].map((m) => `INV-${m[1] ?? ""}`);
}

/** Definitions table plus the current 2026-11-02 implications; other sections are Phase 0 history. */
function parseInvariants(c: Collector, file: DocFile): void {
  const lines = splitLines(file.text);
  const h2 = lines.flatMap((l, i) => (/^## /.test(l) ? [i] : []));
  const firstH2 = h2[0] ?? lines.length;
  for (const u of splitUnits(lines, 0, firstH2)) {
    if (u.kind !== "row") continue;
    const [id = "", definition = ""] = splitCells(u.lines[0] ?? "");
    if (!/^INV-\d+$/.test(id)) continue;
    c.add({
      key: `doc:${file.path}#${id}`,
      type: "requirement",
      title: `${id} ${truncWords(stripMd(definition), 70)}`,
      body: `Definition: ${definition}`,
      status: "req",
      path: file.path,
      startLine: u.start + 1,
      endLine: u.end + 1,
    });
  }
  h2.forEach((start, k) => {
    const end = h2[k + 1] ?? lines.length;
    const heading = lines[start] ?? "";
    if (!CURRENT_INVARIANT_SECTION.test(heading)) {
      c.notes.push(
        `${file.path}: section "${heading.replace(/^## /, "")}" is historical and not imported.`,
      );
      return;
    }
    for (const u of splitUnits(lines, start + 1, end)) {
      if (u.kind !== "bullet") continue;
      const text = unitText(u);
      const own = /^\*\*(INV-\d+)\.\*\*\s*(.*)$/s.exec(text);
      const id = own?.[1];
      const defines = id !== undefined && !c.get(`doc:${file.path}#${id}`);
      const lead = leadOf(text);
      c.add({
        key: defines ? `doc:${file.path}#${id}` : `doc:${file.path}#implication-${slug(lead)}`,
        type: "requirement",
        title: defines
          ? `${id} ${truncWords(stripMd(own?.[2] ?? ""), 70)}`
          : `INV implication: ${lead}`,
        body: text,
        status: /\bdeferred\b/i.test(lead) ? "deferred" : "req",
        path: file.path,
        startLine: u.start + 1,
        endLine: u.end + 1,
      });
    }
  });
}

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------

function crossReferences(c: Collector): void {
  const taskKeys = new Map<string, string>();
  const decisionKeys = new Map<number, string>();
  const invariantKeys = new Map<string, string>();
  for (const n of c.nodes) {
    const inv = n.key.startsWith(`doc:${INVARIANTS}#`) && /#(INV-\d+)$/.exec(n.key)?.[1];
    if (inv) invariantKeys.set(inv, n.key);
    if (n.type === "task") {
      const id = /^(T\d+[bc]?)\b/.exec(n.title)?.[1];
      if (id) taskKeys.set(id, n.key);
    }
    if (n.type === "decision") {
      const d = /^D-(\d+)/.exec(n.title)?.[1];
      if (d) decisionKeys.set(Number(d), n.key);
    }
  }
  const nodes = [...c.nodes];
  for (const n of nodes) {
    if (!["requirement", "decision", "task", "risk", "open_issue"].includes(n.type)) continue;
    const text = `${n.title}\n${n.body}`;
    const type = n.type === "task" || n.key.includes("#AT-") ? "references" : "mentions";
    const targets = [
      ...dRefs(text).flatMap((d) => decisionKeys.get(d) ?? []),
      ...tRefs(text).flatMap((t) => taskKeys.get(t) ?? []),
      ...invRefs(text).flatMap((i) => invariantKeys.get(i) ?? []),
    ];
    for (const to of new Set(targets)) {
      if (to === n.key || c.hasEdgeBetween(n.key, to)) continue;
      c.edge({ type, from: n.key, to, path: n.path, line: n.startLine });
    }
  }
}

/** Parse the cboard docs. Files not present in `files` are skipped; order of `files` does not matter. */
export function parseDocs(files: DocFile[]): ParsedDocs {
  const c = new Collector();
  const sorted = [...files].sort((a, b) => a.path.localeCompare(b.path));
  const find = (p: string): DocFile | undefined => sorted.find((f) => f.path === p);
  const def = find("docs/product-definition.md");
  if (def) parseProductDefinition(c, def);
  const dec = find("docs/decisions/product-redefinition-2026-11-02.md");
  if (dec) {
    parseDecisions(c, dec);
    decisionRelations(c, dec);
  }
  const plan = find("docs/plans/local-milestone.md");
  if (plan) parsePlan(c, plan);
  for (const f of sorted) if (/^docs\/research\/[^/]+\.md$/.test(f.path)) parseResearch(c, f);
  const inv = find(INVARIANTS);
  if (inv) parseInvariants(c, inv);
  crossReferences(c);
  if (c.nodes.some((n) => n.type === "requirement"))
    c.notes.push(
      "section citations (for example 'section 4') are not linked: the registry has no section/document node to point at.",
    );
  return c.result();
}

export function provenanceDetail(
  n: { startLine: number; endLine: number },
  commit: string,
): string {
  return `lines ${String(n.startLine)}-${String(n.endLine)} @ ${commit}`;
}
