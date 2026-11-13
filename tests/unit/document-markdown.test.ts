import { describe, expect, it } from "vitest";
import { documentTreeOf, serialiseDocument, type MarkdownCitation } from "@cboard/graph";

const A = "01a1d293-3988-76a1-b441-b592886c4b12";
const B = "01a1a2ac-c06c-7631-aa36-9c59958f1e73";
const C = "01a1a2ac-c06c-7631-aa37-298887b6691e";
const citations = new Map<string, MarkdownCitation>([
  [A, { title: "Decision A", sources: ["src/a.ts:1-9 @ abc1234", "https://example.org/a"] }],
  [B, { title: "Claim\nB", sources: [] }],
]);

describe("serialiseDocument", () => {
  it("numbers citations by first use, reuses numbers and lists footnotes with sources", () => {
    const md = serialiseDocument({
      pages: [
        {
          title: "Overview",
          level: 1,
          body: `First. [[cite:${B}]]\n\nSecond. [[cite:${A.toUpperCase()}]] and again [[cite:${B}]]`,
        },
      ],
      citations,
    });
    expect(md).toBe(
      [
        "# Overview",
        "",
        "First. [^1]\n\nSecond. [^2] and again [^1]",
        "",
        "[^1]: Claim B.\n[^2]: Decision A. Sources: src/a.ts:1-9 @ abc1234; https://example.org/a",
        "",
      ].join("\n"),
    );
  });

  it("concatenates pages under the document title, shifts body headings, numbers across pages", () => {
    const md = serialiseDocument({
      title: "PRD",
      citations,
      pages: [
        { title: "Overview", level: 2, body: `## Scope\n\nText [[cite:${A}]]` },
        {
          title: "Sub",
          level: 3,
          body: `## Deep\n\n\`\`\`\n## not a heading\n\`\`\`\n\nMore [[cite:${B}]] [[cite:${A}]]`,
        },
      ],
    });
    expect(md).toContain("# PRD\n\n## Overview\n\n### Scope\n\nText [^1]\n\n### Sub\n\n#### Deep");
    expect(md).toContain("```\n## not a heading\n```");
    expect(md).toContain("More [^2] [^1]");
    expect(md.match(/^\[\^\d\]:/gm)).toHaveLength(2);
  });

  it("drops malformed tokens, names unknown nodes unavailable and omits an empty footnote list", () => {
    const md = serialiseDocument({
      pages: [{ title: "P", level: 1, body: `Hi [[cite:draft]] there [[cite:${C}]]` }],
      citations,
    });
    expect(md).toContain("Hi  there [^1]");
    expect(md).toContain("[^1]: Unavailable node.");
    expect(
      serialiseDocument({ pages: [{ title: "P", level: 1, body: "Plain." }], citations }),
    ).toBe("# P\n\nPlain.\n");
  });
});

describe("documentTreeOf", () => {
  it("reports whether the page read hit its limit", () => {
    const some = (truncated: boolean) => Object.assign([], { truncated });
    expect(documentTreeOf(some(true), 3)).toMatchObject({ revision: 3, truncated: true });
    expect(documentTreeOf(some(false), 3).truncated).toBe(false);
  });
});
