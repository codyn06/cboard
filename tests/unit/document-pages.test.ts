import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import {
  DOCUMENT_CONVENTION,
  documentPageProblems,
  guide,
  parseCitations,
  uncitedParagraphs,
} from "@cboard/graph";

const A = "01a1d293-3988-76a1-b441-b592886c4b12";
const B = "01A1A2AC-C06C-7631-AA36-9C59958F1E73";

describe("parseCitations", () => {
  it("returns lower-cased unique ids in order of first use", () => {
    const body = `One [[cite:${A}]]. Two [[cite:${B}]] and again [[cite:${A}]].`;
    expect(parseCitations(body)).toEqual({ ids: [A, B.toLowerCase()], malformed: [] });
  });
  it("reports tokens that are not UUIDs and ignores other brackets", () => {
    const body = "See [[cite:draft-node]] and [[cite:]] but not [[other:x]] or [cite:y].";
    expect(parseCitations(body)).toEqual({ ids: [], malformed: ["draft-node", ""] });
  });
});

describe("uncitedParagraphs", () => {
  it("flags plain paragraphs without a citation and numbers them", () => {
    const body = `## Heading\n\nCited fact. [[cite:${A}]]\n\nUncited fact about the product.\nSecond line.\n\nAnother claim [[cite:${B}]]`;
    expect(uncitedParagraphs(body)).toEqual([
      { index: 3, text: "Uncited fact about the product. Second line." },
    ]);
  });
  it("skips headings, lists, tables, quotes, code fences and blank input", () => {
    const body = [
      "# Title",
      "",
      "- item one",
      "- item two",
      "",
      "1. numbered",
      "",
      "| a | b |",
      "| - | - |",
      "",
      "> quoted",
      "",
      "```",
      "not prose",
      "",
      "still code",
      "```",
      "",
      "   ",
    ].join("\n");
    expect(uncitedParagraphs(body)).toEqual([]);
    expect(uncitedParagraphs("")).toEqual([]);
  });
  it("counts a citation anywhere in the paragraph", () => {
    expect(uncitedParagraphs(`Start [[cite:${A}]] and more text after.`)).toEqual([]);
  });
});

describe("documentPageProblems", () => {
  it("accepts core documents without a title and other slugs with one", () => {
    expect(documentPageProblems({ document: "prd", order: 1 })).toEqual([]);
    expect(
      documentPageProblems({
        document: "architecture",
        documentTitle: "Architecture",
        order: 0,
        overview: true,
      }),
    ).toEqual([]);
  });
  it("rejects bad slug, missing title, non-integer order and non-boolean overview", () => {
    expect(documentPageProblems({ document: "Bad Slug", order: 1 })).toHaveLength(1);
    expect(documentPageProblems({ document: "architecture", order: 1 })).toHaveLength(1);
    expect(documentPageProblems({ document: "prd", order: 1.5 })).toHaveLength(1);
    expect(documentPageProblems({ document: "prd" })).toHaveLength(1);
    expect(documentPageProblems({ document: "prd", order: 1, overview: "yes" })).toHaveLength(1);
  });
});

describe("document convention in graph_guide", () => {
  it("equals docs/agents/document-convention.md (line endings ignored)", () => {
    const file = readFileSync(
      new URL("../../docs/agents/document-convention.md", import.meta.url),
      "utf8",
    ).replace(/\r\n/g, "\n");
    expect(DOCUMENT_CONVENTION).toBe(file);
    expect(guide().markdown).toContain(file);
    expect(guide().documentConvention).toBe(file);
  });
});
