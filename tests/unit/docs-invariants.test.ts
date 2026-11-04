import { describe, it, expect } from "vitest";
import { readFileSync } from "node:fs";
import { parseDocs, type DocFile } from "@cboard/code-context";

const INV = "docs/invariants.md";
const fixture = `# Architecture invariant definitions

Intro paragraph that is not a node.

| ID | Definition |
| --- | --- |
| INV-1 | Source snapshots are never modified in place; change creates a new version. |
| INV-9 | Review and endorsement are recorded separately; an agent cannot approve its own proposal. |

## Phase 0 contract and test implications

- Cite INV-9 in the agent review tests (T14 and T15). Historical Phase 0 guidance.

## Implications of the 2026-11-02 product definition

Source: product-definition.md.

- **INV-2.** Agents can never modify or delete human-authored whiteboard elements (owner D-9).
- **Reviewer.** The Reviewer applies contributions automatically (owner D-14). Its application is never human review (INV-9).
- **Answering assistant (deferred, owner D-13).** Not in the milestone.
`;
const definition = `# Product definition

## 3. Whiteboards [Req]

- Agents cannot change human drawings. This is the current meaning of INV-2. [Req, owner D-9]
- Review stays separate (INV-9, INV-30). [Req]
`;
const decisions = `| # | Question | Answer |
| --- | --- | --- |
| 9 | Human board | Agents never write it |
| 13 | Assistant | Deferred |
| 14 | Reviewer | Deterministic |
`;
const files: DocFile[] = [
  { path: INV, text: fixture },
  { path: "docs/product-definition.md", text: definition },
  { path: "docs/decisions/product-redefinition-2026-11-02.md", text: decisions },
];
const key = (k: string) => `doc:${INV}#${k}`;

describe("docs/invariants.md import", () => {
  const parsed = parseDocs(files);
  const byKey = new Map(parsed.nodes.map((n) => [n.key, n]));
  const has = (type: string, from: string, to: string) =>
    parsed.edges.some((e) => e.type === type && e.from === from && e.to === to);

  it("emits each table definition as an INV requirement with line provenance", () => {
    const inv1 = byKey.get(key("INV-1"));
    expect(inv1).toMatchObject({ type: "requirement", status: "req", path: INV, startLine: 7 });
    expect(inv1?.title).toMatch(/^INV-1 Source snapshots/);
    expect(inv1?.body).toContain("Definition: Source snapshots are never modified");
    expect(byKey.get(key("INV-9"))?.title).toMatch(/^INV-9 /);
  });

  it("emits current implications, using a leading INV id as that invariant's node", () => {
    expect(byKey.get(key("INV-2"))).toMatchObject({ type: "requirement", status: "req" });
    expect(byKey.get(key("INV-2"))?.title).toMatch(/^INV-2 Agents can never modify/);
    const reviewer = byKey.get(key("implication-reviewer"));
    expect(reviewer).toMatchObject({ type: "requirement", status: "req" });
    expect(byKey.get(key("implication-answering-assistant-deferred-owner-d-13"))?.status).toBe(
      "deferred",
    );
  });

  it("skips the historical Phase 0 section and the intro", () => {
    const fromInv = parsed.nodes.filter((n) => n.path === INV).map((n) => n.key);
    expect(fromInv).toHaveLength(5);
    expect(parsed.nodes.some((n) => n.path === INV && /T14|Intro paragraph/.test(n.body))).toBe(
      false,
    );
    expect(parsed.notes.join("\n")).toMatch(/Phase 0 contract and test implications/);
  });

  it("links INV citations and decisions to their nodes", () => {
    expect(has("mentions", key("implication-reviewer"), key("INV-9"))).toBe(true);
    expect(
      has(
        "mentions",
        key("implication-reviewer"),
        "doc:docs/decisions/product-redefinition-2026-11-02.md#D-14",
      ),
    ).toBe(true);
    const pd = parsed.nodes.filter((n) => n.path === "docs/product-definition.md");
    const humanRule = pd.find((n) => n.body.includes("current meaning of INV-2"));
    const review = pd.find((n) => n.body.includes("INV-30"));
    expect(humanRule && has("mentions", humanRule.key, key("INV-2"))).toBe(true);
    expect(review && has("mentions", review.key, key("INV-9"))).toBe(true);
    // INV-30 has no definition in the fixture, so no dangling edge is emitted.
    const keys = new Set(parsed.nodes.map((n) => n.key));
    expect(parsed.edges.every((e) => keys.has(e.from) && keys.has(e.to))).toBe(true);
  });

  it("parses the committed docs/invariants.md", () => {
    const text = readFileSync(new URL("../../docs/invariants.md", import.meta.url), "utf8");
    const real = parseDocs([{ path: INV, text }]).nodes.filter((n) => n.path === INV);
    const ids = real.map((n) => /#(INV-\d+)$/.exec(n.key)?.[1]).filter(Boolean);
    expect(ids).toEqual(["INV-1", "INV-9", "INV-16", "INV-18", "INV-21", "INV-26", "INV-2"]);
    expect(real.length).toBeGreaterThan(ids.length);
    expect(real.every((n) => n.type === "requirement")).toBe(true);
  });
});
