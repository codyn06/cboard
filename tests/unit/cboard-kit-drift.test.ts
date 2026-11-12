import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { briefForRoot } from "../../scripts/cboard-kit/brief.js";
import { DEFAULT_SERVER, pinSyncCommand } from "../../scripts/cboard-kit/config.js";
import { driftLine, isOlder, latestVersion } from "../../scripts/cboard-kit/drift.js";

const PROJECT = "11111111-2222-7333-8444-555555555555";
const dirs: string[] = [];
afterEach(() => {
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});

/** A repository whose kit directory records the given kit version. */
function kitRepo(kit: string) {
  const dir = mkdtempSync(join(tmpdir(), "cboard-drift-"));
  dirs.push(dir);
  writeFileSync(
    join(dir, ".cboard.json"),
    JSON.stringify({ server: DEFAULT_SERVER, projectId: PROJECT }),
  );
  mkdirSync(join(dir, ".cboard"));
  writeFileSync(join(dir, ".cboard", "package.json"), JSON.stringify({ version: kit }));
  return dir;
}

const registry = (version: string, calls: string[]) =>
  ((url: string) => {
    calls.push(url);
    return Promise.resolve(new Response(JSON.stringify({ version }), { status: 200 }));
  }) as unknown as typeof fetch;

/** Answers the MCP calls of the brief and the npm registry lookup. */
const mixed = (latest: string, registryCalls: string[]) =>
  ((url: string, init?: { body?: string }) => {
    if (url.includes("registry.npmjs.org")) {
      registryCalls.push(url);
      return latest === "fail"
        ? Promise.reject(new Error("offline"))
        : Promise.resolve(new Response(JSON.stringify({ version: latest }), { status: 200 }));
    }
    const name = (JSON.parse(String(init?.body)) as { params: { name: string } }).params.name;
    const data =
      name === "list_projects"
        ? [{ id: PROJECT, title: "Connected project" }]
        : name === "graph_activity"
          ? { revision: 1, items: [] }
          : { nodes: [], revision: 1 };
    return Promise.resolve(
      new Response(
        JSON.stringify({ result: { content: [{ type: "text", text: JSON.stringify({ data }) }] } }),
        { status: 200, headers: { "content-type": "application/json" } },
      ),
    );
  }) as unknown as typeof fetch;

describe("kit version pin and drift (#136)", () => {
  it("pins only the default sync command, and only to a real version", () => {
    expect(pinSyncCommand("npx @codyn06/cboard", "1.2.3")).toBe("npx @codyn06/cboard@1.2.3");
    expect(pinSyncCommand("npx @codyn06/cboard", "unknown")).toBe("npx @codyn06/cboard");
    expect(pinSyncCommand("pnpm dlx @codyn06/cboard", "1.2.3")).toBe("pnpm dlx @codyn06/cboard");
  });

  it("compares versions numerically", () => {
    expect(isOlder("0.9.0", "0.10.0")).toBe(true);
    expect(isOlder("1.0.0", "1.0.0")).toBe(false);
    expect(isOlder("2.0.0", "1.9.9")).toBe(false);
    expect(isOlder("unknown", "1.0.0")).toBe(false);
    expect(driftLine("0.1.0", undefined)).toBe("");
  });

  it("suggests reconnecting when the kit is older than npm latest, fetching once a day", async () => {
    const dir = kitRepo("0.1.0");
    const calls: string[] = [];
    const args = { root: dir, env: { CBOARD_PAT: "t" }, kitDir: join(dir, ".cboard") };
    const brief = await briefForRoot({ ...args, fetchImpl: mixed("0.2.0", calls) });
    expect(brief).toContain("npx @codyn06/cboard@latest connect");
    expect(brief).toContain("latest 0.2.0");
    const again = await briefForRoot({ ...args, fetchImpl: mixed("0.9.0", calls) });
    expect(again).toContain("latest 0.2.0");
    expect(calls).toHaveLength(1);
  });

  it("refetches once the cache is a day old", async () => {
    const dir = kitRepo("0.1.0");
    const kitDir = join(dir, ".cboard");
    const calls: string[] = [];
    await latestVersion({ dir: kitDir, fetchImpl: registry("0.2.0", calls), now: 1_000 });
    await latestVersion({ dir: kitDir, fetchImpl: registry("0.2.0", calls), now: 2_000 });
    expect(calls).toHaveLength(1);
    const later = await latestVersion({
      dir: kitDir,
      fetchImpl: registry("0.3.0", calls),
      now: 1_000 + 25 * 3600 * 1000,
    });
    expect(later).toBe("0.3.0");
  });

  it("stays silent when the registry is down or the kit is current", async () => {
    const env = { CBOARD_PAT: "t" };
    const dir = kitRepo("0.1.0");
    const down = await briefForRoot({
      root: dir,
      env,
      kitDir: join(dir, ".cboard"),
      fetchImpl: mixed("fail", []),
    });
    expect(down).toContain('project "Connected project"');
    expect(down).not.toContain("behind npm latest");
    const current = kitRepo("0.2.0");
    const ok = await briefForRoot({
      root: current,
      env,
      kitDir: join(current, ".cboard"),
      fetchImpl: mixed("0.2.0", []),
    });
    expect(ok).not.toContain("behind npm latest");
  });
});
