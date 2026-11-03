import { readdirSync, readFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import { dRefs, parseDocs, splitUnits, tRefs, type DocFile } from "../scripts/docs-parse";

const repoRoot = resolve(dirname(fileURLToPath(import.meta.url)), "../../..");
const read = (p: string): DocFile => ({ path: p, text: readFileSync(join(repoRoot, p), "utf8") });
const files: DocFile[] = [
  read("docs/product-definition.md"),
  read("docs/decisions/product-redefinition-2026-11-02.md"),
  read("docs/plans/local-milestone.md"),
  ...readdirSync(join(repoRoot, "docs/research"))
    .filter((f) => f.endsWith(".md"))
    .map((f) => read(`docs/research/${f}`)),
];
const PLAN = "doc:docs/plans/local-milestone.md";
const DEC = "doc:docs/decisions/product-redefinition-2026-11-02.md";

describe("import-docs parsing", () => {
  const parsed = parseDocs(files);
  const has = (type: string, from: string, to: string): boolean =>
    parsed.edges.some((e) => e.type === type && e.from === from && e.to === to);

  it("finds D-22 qualifying D-19 and D-14 superseding D-10", () => {
    expect(has("qualifies", `${DEC}#D-22`, `${DEC}#D-19`)).toBe(true);
    expect(has("supersedes", `${DEC}#D-14`, `${DEC}#D-10`)).toBe(true);
  });

  it("finds T6 depends_on T3 and T11 depends_on T6b", () => {
    expect(has("depends_on", `${PLAN}#T6`, `${PLAN}#T3`)).toBe(true);
    expect(has("depends_on", `${PLAN}#T11`, `${PLAN}#T6b`)).toBe(true);
    expect(parsed.nodes.find((n) => n.key === `${PLAN}#T10`)?.status).toBe("deferred");
  });

  it("links T9 to acceptance rows 6-8 and T11 to rows 2-4 and 9-11", () => {
    const refs = (t: string): string[] =>
      parsed.edges
        .filter(
          (e) => e.type === "references" && e.from === `${PLAN}#${t}` && e.to.includes("#AT-"),
        )
        .map((e) => e.to.split("#AT-")[1] ?? "")
        .sort();
    expect(refs("T9")).toEqual(["6", "7", "8"]);
    expect(refs("T11")).toEqual(["10", "11", "2", "3", "4", "9"]);
  });

  it("uses only registry types and relations, with unique titles per type", () => {
    const types = new Set([
      "requirement",
      "decision",
      "task",
      "risk",
      "open_issue",
      "source",
      "claim",
    ]);
    const relations = new Set([
      "qualifies",
      "supersedes",
      "depends_on",
      "references",
      "mentions",
      "derived_from",
    ]);
    expect(parsed.nodes.every((n) => types.has(n.type))).toBe(true);
    expect(parsed.edges.every((e) => relations.has(e.type))).toBe(true);
    const seen = new Set(parsed.nodes.map((n) => `${n.type}|${n.title.toLowerCase()}`));
    expect(seen.size).toBe(parsed.nodes.length);
    expect(parsed.nodes.every((n) => Buffer.byteLength(n.body) <= 8192)).toBe(true);
  });

  it("produces identical client keys on a second parse, whatever the file order", () => {
    const again = parseDocs([...files].reverse());
    expect(again.nodes.map((n) => n.key).sort()).toEqual(parsed.nodes.map((n) => n.key).sort());
    expect(again.edges.length).toBe(parsed.edges.length);
    expect(new Set(parsed.nodes.map((n) => n.key)).size).toBe(parsed.nodes.length);
  });

  it("parses reference ranges and units", () => {
    expect(dRefs("see D-15..D-18 and D-6/D-10")).toEqual([15, 16, 17, 18, 6, 10]);
    expect(tRefs("Deps: T6b, T7 and T10")).toEqual(["T6b", "T7", "T10"]);
    const units = splitUnits(["- a", "  more", "", "- b", "", "para"], 0, 6);
    expect(units.map((u) => [u.kind, u.start, u.end])).toEqual([
      ["bullet", 0, 1],
      ["bullet", 3, 3],
      ["para", 5, 5],
    ]);
  });
});
