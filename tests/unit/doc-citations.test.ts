import { describe, expect, it } from "vitest";
import { citationNumbers, linkCitations } from "../../apps/web/src/docs/citations.js";

const A = "0f1e2d3c-4b5a-4968-8776-655443322110";
const B = "11111111-2222-4333-8444-555555555555";
const cite = (id: string, number: number) => ({
  number,
  nodeId: id,
  title: "t",
  type: null,
  status: null,
  sources: [],
  available: true,
});

describe("linkCitations", () => {
  const numbers = citationNumbers([cite(A, 1), cite(B, 2)]);

  it("turns known markers into numbered links, matching ids case-insensitively", () => {
    expect(linkCitations(`Claim [[cite:${A.toUpperCase()}]] and [[cite:${B}]].`, numbers)).toBe(
      "Claim [1](cboard-cite:1) and [2](cboard-cite:2).",
    );
  });

  it("drops unknown ids and empty markers", () => {
    expect(
      linkCitations("x [[cite:99999999-0000-4000-8000-000000000000]] y [[cite:]]", numbers),
    ).toBe("x  y ");
  });

  it("repeats a number for a repeated citation and leaves other text alone", () => {
    expect(linkCitations(`[[cite:${A}]][[cite:${A}]] [text](https://x.y)`, numbers)).toBe(
      "[1](cboard-cite:1)[1](cboard-cite:1) [text](https://x.y)",
    );
  });
});
