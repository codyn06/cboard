import { describe, expect, it } from "vitest";
import { mergeData, emptyData, parseMarkdown, parseInline, safeHref } from "../client/graph/api";
import type { GraphNode } from "../shared/types";

describe("graph client helpers", () => {
  it("parses paragraphs, lists, bold and links, dropping unsafe hrefs", () => {
    const blocks = parseMarkdown(
      "Hello **world**\n\n- a\n- b\n\n1. one\n\n[x](javascript:alert(1)) [ok](https://e.com)",
    );
    expect(blocks.map((b) => b.t)).toEqual(["p", "ul", "ol", "p"]);
    const last = blocks[3];
    expect(last?.t === "p" && last.inl.filter((i) => i.t === "link")).toEqual([
      { t: "link", v: "ok", href: "https://e.com" },
    ]);
    expect(safeHref("#node:n1")).toBe("#node:n1");
    expect(safeHref("data:text/html,x")).toBeNull();
  });

  it("keeps html as plain text", () => {
    expect(parseInline("<script>x</script>")).toEqual([{ t: "text", v: "<script>x</script>" }]);
  });

  it("merges without removing", () => {
    const n = { id: "a", title: "A" } as GraphNode;
    const d = mergeData(emptyData(), [n], []);
    const d2 = mergeData(d, [{ ...n, title: "B" }], []);
    expect(Object.keys(d2.nodes)).toEqual(["a"]);
    expect(d2.nodes.a?.title).toBe("B");
  });
});
