import { describe, expect, it } from "vitest";
import { hrefFor, parseRoute, type AppRoute } from "../../apps/web/src/shell/route.js";

const base: AppRoute = {
  projectId: "p 1",
  surface: "graph",
  boardId: null,
  doc: "prd",
  page: null,
  nodeId: null,
  focus: 0,
};

describe("app routes", () => {
  it("reads the home path as the graph of no project yet", () => {
    expect(parseRoute("/", "")).toEqual({ ...base, projectId: null });
    expect(parseRoute("/anything/else", "")).toEqual({ ...base, projectId: null });
  });

  it("reads each surface and its sub-state", () => {
    expect(parseRoute("/projects/p%201/boards", "")).toEqual({ ...base, surface: "boards" });
    expect(parseRoute("/projects/p%201/boards/b%2F2/", "")).toEqual({
      ...base,
      surface: "boards",
      boardId: "b/2",
    });
    expect(parseRoute("/projects/p%201/graph", "?node=n-1")).toEqual({ ...base, nodeId: "n-1" });
    expect(parseRoute("/projects/p%201/docs", "")).toEqual({ ...base, surface: "docs" });
    expect(parseRoute("/projects/p%201/docs/plan", "")).toEqual({
      ...base,
      surface: "docs",
      doc: "plan",
    });
  });

  it("reads focus depth only with a node, clamped to 1 or 2", () => {
    expect(parseRoute("/projects/p%201/graph", "?node=n&focus=2")).toEqual({
      ...base,
      nodeId: "n",
      focus: 2,
    });
    expect(parseRoute("/projects/p%201/graph", "?node=n&focus=9").focus).toBe(0);
    expect(parseRoute("/projects/p%201/graph", "?focus=1").focus).toBe(0);
  });

  it("reads a document slug and page id; old /docs/:kind links keep working", () => {
    expect(parseRoute("/projects/p/docs/architecture", "")).toMatchObject({
      doc: "architecture",
      page: null,
    });
    expect(parseRoute("/projects/p/docs/prd/0f1e", "")).toMatchObject({ doc: "prd", page: "0f1e" });
    expect(parseRoute("/projects/p/boards/a/b", "").projectId).toBeNull();
  });

  it("falls back on malformed document slugs and bad encodings", () => {
    expect(parseRoute("/projects/p/docs/No!", "").doc).toBe("prd");
    expect(parseRoute("/projects/%E0%A4%A/graph", "").projectId).toBeNull();
  });

  it("round-trips every route through hrefFor", () => {
    const routes: AppRoute[] = [
      { ...base, surface: "boards" },
      { ...base, surface: "boards", boardId: "b/2" },
      { ...base, nodeId: "n 1" },
      { ...base, nodeId: "n 1", focus: 1 },
      { ...base, surface: "docs", doc: "handoff" },
      { ...base, surface: "docs", doc: "prd", page: "p/1" },
    ];
    for (const route of routes) {
      const url = new URL(hrefFor(route), "http://x");
      expect(parseRoute(url.pathname, url.search)).toEqual(route);
    }
    expect(hrefFor({ ...base, projectId: null })).toBe("/");
  });
});
