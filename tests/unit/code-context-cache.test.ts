/* eslint-disable @typescript-eslint/require-await -- Async mocks implement the API contract. */
import { mkdtempSync, readdirSync, rmSync, statSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { ContextApi, GraphHttpError } from "../../packages/code-context/src/api.js";
import { fileHeadStore, readHeads, type HeadStore } from "../../packages/code-context/src/cache.js";

type Row = { id: string; revision: number; lifecycle: string; title?: string };
const row = (id: string, revision: number, lifecycle = "active", title = id): Row => ({
  id,
  revision,
  lifecycle,
  title,
});
const memory = (): HeadStore & { data: Map<string, string> } => {
  const data = new Map<string, string>();
  return { data, get: (k) => data.get(k), set: (k, v) => void data.set(k, v) };
};
const stored = (store: { data: Map<string, string> }) =>
  JSON.parse([...store.data.values()][0] ?? "null") as {
    v: number;
    revision: number;
    rows: Row[];
  } | null;
const rowsOf = async (...args: Parameters<typeof readHeads<Row>>) =>
  (await readHeads<Row>(...args)).rows;

describe("readHeads", () => {
  it("reads in full without a store", async () => {
    const fetch = vi.fn(async () => ({ rows: [row("a", 1)], revision: 5 }));
    expect(await readHeads(undefined, "k", fetch)).toEqual({ rows: [row("a", 1)], steady: false });
    expect(fetch).toHaveBeenCalledWith();
  });
  it("is steady for a delta of edits and new rows, not for a revived row", async () => {
    const store = memory();
    await readHeads(store, "k", async () => ({ rows: [row("a", 1)], revision: 5 }));
    const delta = await readHeads(store, "k", async () => ({
      rows: [row("a", 2), row("n", 1), row("gone", 3, "superseded")],
      revision: 6,
    }));
    expect(delta.steady).toBe(true);
    const revived = await readHeads(store, "k", async () => ({
      rows: [row("back", 3)],
      revision: 7,
    }));
    expect(revived).toMatchObject({ steady: false });
    expect(revived.rows.map((r) => r.id).sort()).toEqual(["a", "back", "n"]);
  });
  it("reads in full when asked for a fresh read", async () => {
    const store = memory();
    await readHeads(store, "k", async () => ({ rows: [row("a", 1)], revision: 5 }));
    const calls: (number | undefined)[] = [];
    await readHeads(
      store,
      "k",
      async (since) => {
        calls.push(since);
        return { rows: [], revision: 6 };
      },
      true,
    );
    expect(calls).toEqual([undefined]);
    expect(stored(store)).toMatchObject({ revision: 6, rows: [] });
  });
  it("saves a full read and then asks only for the delta", async () => {
    const store = memory();
    await readHeads(store, "k", async () => ({ rows: [row("a", 1), row("b", 1)], revision: 5 }));
    expect(stored(store)).toMatchObject({ v: 1, revision: 5 });
    const calls: (number | undefined)[] = [];
    const rows = await rowsOf(store, "k", async (since) => {
      calls.push(since);
      return { rows: [row("b", 2, "active", "b2"), row("c", 1)], revision: 7 };
    });
    expect(calls).toEqual([5]);
    expect(rows.map((r) => [r.id, r.revision]).sort()).toEqual([
      ["a", 1],
      ["b", 2],
      ["c", 1],
    ]);
    expect(rows.find((r) => r.id === "b")?.title).toBe("b2");
    expect(stored(store)?.revision).toBe(7);
  });
  it("keeps the higher revision and drops inactive rows", async () => {
    const store = memory();
    await readHeads(store, "k", async () => ({
      rows: [row("a", 3), row("b", 1), row("c", 1)],
      revision: 5,
    }));
    const rows = await rowsOf(store, "k", async () => ({
      rows: [row("a", 2, "active", "stale"), row("b", 2, "superseded"), row("d", 1, "withdrawn")],
      revision: 6,
    }));
    expect(rows.map((r) => r.id).sort()).toEqual(["a", "c"]);
    expect(rows.find((r) => r.id === "a")?.revision).toBe(3);
    expect(
      stored(store)
        ?.rows.map((r) => r.id)
        .sort(),
    ).toEqual(["a", "c"]);
  });
  it.each([
    ["unparseable", "{nope"],
    ["wrong version", JSON.stringify({ v: 2, revision: 1, rows: [] })],
    ["malformed", JSON.stringify({ v: 1, revision: "x", rows: {} })],
    ["null row", JSON.stringify({ v: 1, revision: 1, rows: [null] })],
    ["row without id", JSON.stringify({ v: 1, revision: 1, rows: [{ revision: 1 }] })],
  ])("falls back to a full read on a %s entry", async (_name, value) => {
    const store = memory();
    store.set("k", value);
    const calls: (number | undefined)[] = [];
    const rows = await rowsOf(store, "k", async (since) => {
      calls.push(since);
      return { rows: [row("a", 1)], revision: 2 };
    });
    expect(calls).toEqual([undefined]);
    expect(rows).toEqual([row("a", 1)]);
    expect(stored(store)).toMatchObject({ v: 1, revision: 2 });
  });
  it("falls back to a full read when the server rejects since with 400", async () => {
    const store = memory();
    await readHeads(store, "k", async () => ({ rows: [row("a", 1)], revision: 5 }));
    const calls: (number | undefined)[] = [];
    const rows = await rowsOf(store, "k", async (since) => {
      calls.push(since);
      if (since !== undefined) throw new GraphHttpError(400);
      return { rows: [row("z", 1)], revision: 6 };
    });
    expect(calls).toEqual([5, undefined]);
    expect(rows).toEqual([row("z", 1)]);
  });
  it("does not swallow other errors", async () => {
    const store = memory();
    await readHeads(store, "k", async () => ({ rows: [], revision: 5 }));
    await expect(
      readHeads(store, "k", async () => {
        throw new GraphHttpError(500);
      }),
    ).rejects.toThrow("500");
  });
  it("falls back to a full read when the server revision went backwards", async () => {
    const store = memory();
    await readHeads(store, "k", async () => ({ rows: [row("old", 1)], revision: 50 }));
    const calls: (number | undefined)[] = [];
    const rows = await rowsOf(store, "k", async (since) => {
      calls.push(since);
      return { rows: [row("new", 1)], revision: 3 };
    });
    expect(calls).toEqual([50, undefined]);
    expect(rows).toEqual([row("new", 1)]);
    expect(stored(store)?.revision).toBe(3);
  });
});

describe("fileHeadStore", () => {
  const dirs: string[] = [];
  afterEach(() => {
    for (const d of dirs.splice(0)) rmSync(d, { recursive: true, force: true });
  });
  it("round-trips values under a hashed file name and returns undefined when absent", () => {
    const dir = mkdtempSync(join(tmpdir(), "cboard-heads-"));
    dirs.push(dir);
    const store = fileHeadStore(join(dir, "nested"));
    expect(store.get("nodes|http://x|p|ns")).toBeUndefined();
    store.set("nodes|http://x|p|ns", '{"v":1}');
    expect(store.get("nodes|http://x|p|ns")).toBe('{"v":1}');
    expect(fileHeadStore(join(dir, "nested")).get("nodes|http://x|p|ns")).toBe('{"v":1}');
    const files = readdirSync(join(dir, "nested"));
    expect(files).toHaveLength(1);
    expect(files[0]).toMatch(/^[0-9a-f]{64}\.json$/);
    if (process.platform !== "win32")
      expect(statSync(join(dir, "nested", files[0] ?? "")).mode & 0o777).toBe(0o600);
    store.set("nodes|http://x|p|ns", "second");
    expect(store.get("nodes|http://x|p|ns")).toBe("second");
    expect(readdirSync(join(dir, "nested"))).toHaveLength(1);
  });
});

describe("ContextApi paging revision", () => {
  afterEach(() => vi.unstubAllGlobals());
  const project = "11111111-1111-1111-1111-111111111111";
  it("all() and allEdges() report the minimum page revision", async () => {
    const urls: string[] = [];
    vi.stubGlobal("fetch", async (url: string) => {
      urls.push(url);
      const first = !url.includes("cursor=");
      const base = { truncated: first, ...(first ? { nextCursor: "c1" } : {}) };
      return Response.json(
        url.includes("/edges?")
          ? { ...base, edges: [], revision: first ? 9 : 7 }
          : { ...base, nodes: [], edges: [], revision: first ? 9 : 7 },
      );
    });
    const api = new ContextApi("http://127.0.0.1:1", project, "t");
    expect((await api.all({ namespace: "ns" })).revision).toBe(7);
    expect(await api.allEdges("ns")).toMatchObject({ edges: [], revision: 7 });
    expect(urls.some((u) => u.includes("/edges?") && !u.includes("include_inactive"))).toBe(true);
  });
  it("allEdges sends include_inactive and since only for a delta read", async () => {
    const urls: string[] = [];
    vi.stubGlobal("fetch", async (url: string) => {
      urls.push(url);
      return Response.json({ edges: [], truncated: false, revision: 4 });
    });
    const api = new ContextApi("http://127.0.0.1:1", project, "t");
    await api.allEdges("ns", 3);
    expect(urls[0]).toContain("include_inactive=true");
    expect(urls[0]).toContain("since=3");
  });
  it("nodeHeads and edgeHeads read the delta since the cached revision", async () => {
    const urls: string[] = [];
    vi.stubGlobal("fetch", async (url: string) => {
      urls.push(url);
      return Response.json(
        url.includes("/edges?")
          ? { edges: [], truncated: false, revision: 4 }
          : { nodes: [], edges: [], truncated: false, revision: 4 },
      );
    });
    const store = memory();
    const api = new ContextApi("http://127.0.0.1:1", project, "t", { heads: store });
    await api.nodeHeads("ns");
    await api.edgeHeads("ns");
    expect(urls.every((u) => !u.includes("since="))).toBe(true);
    await api.nodeHeads("ns");
    await api.edgeHeads("ns");
    expect(urls).toHaveLength(4);
    expect(urls[2]).toContain("since=4");
    expect(urls[2]).toContain("include_inactive=true");
    expect(urls[3]).toContain("since=4");
    expect(store.data.size).toBe(2);
  });
});
