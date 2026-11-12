import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createServer, type Server } from "node:http";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { briefForRoot } from "../../scripts/cboard-kit/brief.js";
import { connectCheck } from "../../scripts/cboard-kit/connect-check.js";
import { McpError } from "../../scripts/cboard-kit/mcp.js";
import { WAKE_MESSAGE, retryWake } from "../../scripts/cboard-kit/wait.js";

const PROJECT = "11111111-2222-7333-8444-555555555555";
const servers: Server[] = [];
const dirs: string[] = [];
afterEach(() => {
  for (const s of servers.splice(0)) s.close();
  for (const d of dirs.splice(0)) rmSync(d, { recursive: true, force: true });
});

const transient = () => new McpError("error", "down", true);
const instant = { sleep: () => Promise.resolve() };

describe("retryWake", () => {
  it("prints the wake-up message once and succeeds after the service wakes", async () => {
    let calls = 0;
    const woke: string[] = [];
    const result = await retryWake(
      () => (++calls < 4 ? Promise.reject(transient()) : Promise.resolve("up")),
      { budgetMs: 90_000, onWake: (m) => woke.push(m), ...instant },
    );
    expect(result).toBe("up");
    expect(calls).toBe(4);
    expect(woke).toEqual([WAKE_MESSAGE]);
  });

  it("does not wait for a rejected token", async () => {
    let calls = 0;
    const err = new McpError("unauthorized", "401");
    await expect(
      retryWake(
        () => {
          calls++;
          return Promise.reject(err);
        },
        { budgetMs: 90_000, ...instant },
      ),
    ).rejects.toBe(err);
    expect(calls).toBe(1);
  });

  it("gives up with the last error when the budget is spent", async () => {
    let t = 0;
    const woke: string[] = [];
    await expect(
      retryWake(() => Promise.reject(transient()), {
        budgetMs: 20_000,
        onWake: (m) => woke.push(m),
        now: () => t,
        sleep: (ms) => {
          t += ms;
          return Promise.resolve();
        },
      }),
    ).rejects.toThrow("down");
    expect(t).toBeLessThanOrEqual(20_000);
    expect(t).toBeGreaterThan(10_000);
    expect(woke).toHaveLength(1);
  });
});

/** A fake cboard that answers 503 until `wakeAfter` /mcp requests have been made. */
async function slowServer(wakeAfter: number) {
  const state = { mcp: 0 };
  const server = createServer((req, res) => {
    if (req.url === "/healthz") return void res.writeHead(200).end("ok");
    let raw = "";
    req.on("data", (c: Buffer) => (raw += c.toString()));
    req.on("end", () => {
      if (++state.mcp <= wakeAfter) return void res.writeHead(503).end("waking");
      const name = (JSON.parse(raw) as { params: { name: string } }).params.name;
      const data: Record<string, unknown> = {
        list_projects: [{ id: PROJECT, title: "Wake project" }],
        query_graph: { nodes: [] },
        graph_activity: { revision: 7, items: [] },
        get_contribution_status: { status: "applied" },
      };
      res.writeHead(200, { "content-type": "application/json" }).end(
        JSON.stringify({
          jsonrpc: "2.0",
          id: 1,
          result: { content: [{ type: "text", text: JSON.stringify({ data: data[name] }) }] },
        }),
      );
    });
  });
  await new Promise<void>((r) => server.listen(0, "127.0.0.1", r));
  servers.push(server);
  return { state, url: `http://127.0.0.1:${String((server.address() as AddressInfo).port)}` };
}

function repo(server: string) {
  const dir = mkdtempSync(join(tmpdir(), "cboard-wake-"));
  dirs.push(dir);
  writeFileSync(join(dir, ".cboard.json"), JSON.stringify({ server, projectId: PROJECT }));
  return dir;
}
// A local-looking server: CBOARD_API_PORT points the kit at the fake.
const envFor = (url: string) => ({
  CBOARD_PAT: "t",
  CBOARD_GRAPH_URL: url,
  CBOARD_API_PORT: new URL(url).port,
});

describe("slow fake server", () => {
  it("check waits, announces once and connects", async () => {
    const { url, state } = await slowServer(3);
    const woke: string[] = [];
    const result = await connectCheck(envFor(url), repo(url), {
      wake: { budgetMs: 60_000, onWake: (m: string) => woke.push(m), ...instant },
    });
    expect(result.code).toBe(0);
    // 3 cold-start failures, list_projects, then the optional whoami probe.
    expect(state.mcp).toBe(5);
    expect(woke).toEqual([WAKE_MESSAGE]);
  });

  it("check reports a clear hard failure when the service never wakes", async () => {
    const { url } = await slowServer(Infinity);
    let t = 0;
    const result = await connectCheck(envFor(url), repo(url), {
      wake: {
        budgetMs: 5_000,
        onWake: () => undefined,
        now: () => t,
        sleep: (ms: number) => {
          t += ms;
          return Promise.resolve();
        },
      },
    });
    expect(result.code).toBe(1);
    expect(result.message).toContain("did not wake");
    expect(result.message).toContain(url);
  });

  it("brief succeeds after a delay, caches itself, then falls back to the stale cache", async () => {
    const { url } = await slowServer(2);
    const dir = repo(url);
    const wake = { budgetMs: 60_000, onWake: () => undefined, ...instant };
    const fresh = await briefForRoot({ root: dir, env: envFor(url), wake });
    expect(fresh).toContain('project "Wake project"');
    expect(fresh).not.toContain("stale");
    const cache = JSON.parse(readFileSync(join(dir, ".cboard", "brief-cache.json"), "utf8")) as {
      brief: string;
    };
    expect(cache.brief).toBe(fresh);

    const stale = await briefForRoot({
      root: dir,
      env: envFor(url),
      fetchImpl: () => Promise.reject(new Error("down")),
      wake: { budgetMs: 0, onWake: () => undefined },
    });
    expect(stale).toMatch(/^cboard graph brief is stale \(saved .+ ago;/);
    expect(stale).toContain('project "Wake project"');
  });

  it("brief without a cache says the graph is unavailable", async () => {
    const brief = await briefForRoot({
      root: repo("http://127.0.0.1:1"),
      env: envFor("http://127.0.0.1:1"),
      fetchImpl: () => Promise.reject(new Error("down")),
      wake: { budgetMs: 0 },
    });
    expect(brief).toContain("cboard graph brief unavailable");
  });
});

describe("code-sync client", () => {
  it("waits through 503s, announces once, then answers", async () => {
    const { ContextApi } = await import("../../packages/code-context/src/api.js");
    const { url, state } = await slowServer(2);
    const woke: string[] = [];
    // 127.0.0.1 is local, so ask for a wake budget explicitly.
    const api = new ContextApi(url, PROJECT, "t", {
      budgetMs: 60_000,
      onWake: (m) => woke.push(m),
      ...instant,
    });
    await expect(api.contributionRecorded("c1")).resolves.toBe(true);
    expect(state.mcp).toBe(3);
    expect(woke).toEqual([WAKE_MESSAGE]);
  });
});
