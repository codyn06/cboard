import { describe, expect, it } from "vitest";
import { fitList } from "@cboard/mcp";

const bytes = (v: unknown) => Buffer.byteLength(JSON.stringify(v));
const wrapped = (data: unknown) => bytes({ untrusted: true, notice: "x".repeat(79), data });
const rows = (n: number) =>
  Array.from({ length: n }, (_, i) => ({
    id: `id${String(i).padStart(4, "0")}`,
    pad: "p".repeat(100),
  }));

describe("fitList (MCP read budget)", () => {
  it("returns a result that fits unchanged", () => {
    const r = { items: rows(3), truncated: false };
    expect(fitList(r, { key: "items", notice: "n" })).toBe(r);
  });
  it("drops trailing items, marks truncated and points the cursor after the last kept item", () => {
    const r = { items: rows(100), truncated: false };
    const out = fitList(r, {
      key: "items",
      notice: "Trimmed.",
      cursorField: "next",
      cursorAt: (n) => r.items[n - 1]?.id ?? "",
      budget: 3000,
    });
    expect(out.items.length).toBeGreaterThan(1);
    expect(out.items.length).toBeLessThan(100);
    expect(out).toMatchObject({ truncated: true, next: out.items.at(-1)?.id });
    expect(out.items).toEqual(r.items.slice(0, out.items.length));
    expect((out as { notice?: string }).notice).toBe("Trimmed.");
    expect(wrapped(out)).toBeLessThanOrEqual(3000 + 10);
    // The longest fitting prefix: one more item would not fit.
    const more = { ...out, items: r.items.slice(0, out.items.length + 1) };
    expect(wrapped(more)).toBeGreaterThan(3000 - 200);
  });
  it("without a cursor keeps truncated and the notice but adds no continuation", () => {
    const out = fitList(
      { items: rows(100) },
      { key: "items", notice: "Lower limit.", budget: 3000 },
    );
    expect(out).toMatchObject({ truncated: true, notice: "Lower limit." });
    expect(out).not.toHaveProperty("next");
  });
  it("appends to an existing notice and always keeps one item", () => {
    const big = [
      { id: "a", pad: "p".repeat(5000) },
      { id: "b", pad: "p" },
    ];
    const out = fitList(
      { items: big, notice: "Earlier." },
      { key: "items", notice: "Trimmed.", budget: 1000 },
    );
    expect(out.items.map((i) => i.id)).toEqual(["a"]);
    expect(out.notice).toBe("Earlier. Trimmed.");
  });
  it("cuts an oversized body last and marks it", () => {
    const r = {
      node: { body: "b".repeat(5000), bodyTruncated: undefined as boolean | undefined },
      items: rows(10),
    };
    const out = fitList(r, {
      key: "items",
      notice: "Trimmed.",
      cursorField: "next",
      cursorAt: (n) => r.items[n - 1]?.id ?? "",
      shrink: (x) =>
        x.node.body
          ? {
              ...x,
              node: { body: x.node.body.slice(0, x.node.body.length >> 1), bodyTruncated: true },
            }
          : undefined,
      budget: 2000,
    });
    expect(out.items.length).toBeGreaterThanOrEqual(1);
    expect(out.node.bodyTruncated).toBe(true);
    expect(out.node.body.length).toBeLessThan(5000);
    expect(wrapped(out)).toBeLessThanOrEqual(2000 + 10);
    expect((out as { next?: string }).next).toBe(out.items.at(-1)?.id);
  });
  it("handles an empty list", () => {
    expect(fitList({ items: [] as unknown[] }, { key: "items", notice: "n" })).toEqual({
      items: [],
    });
  });
});
