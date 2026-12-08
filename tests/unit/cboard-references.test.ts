/* eslint-disable @typescript-eslint/no-explicit-any, @typescript-eslint/no-unsafe-member-access, @typescript-eslint/no-unsafe-assignment -- Parsed JSON fixtures are inspected by shape. */
import { execFileSync, spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync, mkdirSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { CBOARD_ROOT, ConnectError, connect } from "../../scripts/cboard-connect.js";
import { briefForRoot } from "../../scripts/cboard-kit/brief.js";
import { connectCheck } from "../../scripts/cboard-kit/connect-check.js";
import { headersResult } from "../../scripts/cboard-kit/headers.js";

const PROJECT = "11111111-2222-7333-8444-555555555555";
const REF_A = "aaaaaaaa-2222-7333-8444-555555555555";
const REF_B = "bbbbbbbb-2222-7333-8444-555555555555";
const SERVER = "http://127.0.0.1:3847";

const dirs: string[] = [];
afterEach(() => {
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});
function repo() {
  const dir = mkdtempSync(join(tmpdir(), "cboard-refs-"));
  dirs.push(dir);
  execFileSync("git", ["init", "-q", dir], { stdio: "ignore" });
  return dir;
}
const read = (dir: string, file: string) => readFileSync(join(dir, file), "utf8");
const readJson = (dir: string, file: string) => JSON.parse(read(dir, file)) as Record<string, any>;
const run = (dir: string, options: Parameters<typeof connect>[0] = {}) =>
  connect({ repo: dir, project: PROJECT, env: {}, ...options });
const serverNames = (dir: string) => Object.keys(readJson(dir, ".mcp.json").mcpServers as object);
const twoRefs = [
  { name: "docs", projectId: REF_A },
  { name: "platform", projectId: REF_B },
];

describe("connect --reference", () => {
  it("writes config, MCP entries, enabled servers, ignore lines, hints and AGENTS rules", () => {
    const dir = repo();
    const result = run(dir, { references: twoRefs });
    expect(readJson(dir, ".cboard.json").references).toEqual([
      { name: "docs", projectId: REF_A, tokenFile: ".cboard/ref-docs.token" },
      { name: "platform", projectId: REF_B, tokenFile: ".cboard/ref-platform.token" },
    ]);
    const servers = readJson(dir, ".mcp.json").mcpServers;
    expect(Object.keys(servers as object)).toEqual([
      "cboard",
      "cboard-ref-docs",
      "cboard-ref-platform",
    ]);
    expect(servers["cboard-ref-docs"]).toMatchObject({
      type: "http",
      url: `\${CBOARD_GRAPH_URL:-${SERVER}}/mcp`,
      headersHelper: "node .cboard/headers.js docs",
    });
    expect(servers.cboard.headersHelper).toBe("node .cboard/headers.js");
    expect(readJson(dir, ".claude/settings.json").enabledMcpjsonServers).toEqual([
      "cboard",
      "cboard-ref-docs",
      "cboard-ref-platform",
    ]);
    const ignore = read(dir, ".gitignore");
    expect(ignore).toContain(".cboard/ref-docs.token");
    expect(ignore).toContain(".cboard/ref-platform.token");
    const text = result.lines.join("\n");
    expect(text).toContain("Reference docs: no token yet");
    expect(text).toContain(".cboard/ref-platform.token");
    const agents = read(dir, "AGENTS.md");
    expect(agents).toContain("are READ-ONLY");
    expect(agents).toContain("cboard-ref-<name>");
    expect(agents).toContain("never call");
  });

  it("is idempotent, keeps a custom token file and an unrelated MCP server", () => {
    const dir = repo();
    writeFileSync(
      join(dir, ".mcp.json"),
      JSON.stringify({ mcpServers: { other: { command: "x" } } }),
    );
    run(dir, { references: [{ name: "docs", projectId: REF_A, tokenFile: ".cboard/mine.token" }] });
    const again = run(dir, { references: twoRefs.slice(0, 1) });
    expect(again.changed).toEqual([]);
    expect(readJson(dir, ".cboard.json").references[0].tokenFile).toBe(".cboard/mine.token");
    expect(readJson(dir, ".mcp.json").mcpServers.other).toEqual({ command: "x" });
  });

  it("main project setup is unchanged without references", () => {
    const dir = repo();
    run(dir);
    const config = readJson(dir, ".cboard.json");
    expect(config).not.toHaveProperty("references");
    expect(serverNames(dir)).toEqual(["cboard"]);
    expect(read(dir, "AGENTS.md")).not.toContain("READ-ONLY");
  });

  it("--remove-reference drops config, MCP entry and enabled server but keeps the token file", () => {
    const dir = repo();
    run(dir, { references: twoRefs });
    mkdirSync(join(dir, ".cboard"), { recursive: true });
    writeFileSync(join(dir, ".cboard", "ref-docs.token"), "secret\n");
    const result = run(dir, { removeReferences: ["docs"] });
    expect(
      (readJson(dir, ".cboard.json").references as { name: string }[]).map((r) => r.name),
    ).toEqual(["platform"]);
    expect(serverNames(dir)).toEqual(["cboard", "cboard-ref-platform"]);
    expect(readJson(dir, ".claude/settings.json").enabledMcpjsonServers).not.toContain(
      "cboard-ref-docs",
    );
    expect(existsSync(join(dir, ".cboard", "ref-docs.token"))).toBe(true);
    expect(result.lines.join("\n")).toContain("Reference docs removed");
    expect(run(dir, { removeReferences: ["docs"] }).warnings).toContain(
      "no reference named docs to remove",
    );
    run(dir, { removeReferences: ["platform"] });
    expect(readJson(dir, ".cboard.json")).not.toHaveProperty("references");
    expect(read(dir, "AGENTS.md")).not.toContain("READ-ONLY");
  });

  it("rejects bad names, ids and token paths before writing anything", () => {
    const dir = repo();
    for (const bad of [
      { name: "Bad Name", projectId: REF_A },
      { name: "ok", projectId: "not-a-uuid" },
      { name: "ok", projectId: REF_A, tokenFile: "../outside" },
    ]) {
      expect(() => run(dir, { references: [bad] })).toThrow(ConnectError);
    }
    expect(existsSync(join(dir, ".cboard.json"))).toBe(false);
  });

  it("the CLI pairs --reference with --name and the written helper uses the reference token only", () => {
    const dir = repo();
    const cli = join(CBOARD_ROOT, "scripts", "cboard-connect.js");
    const env = { ...process.env, CBOARD_PAT: "" };
    const ok = spawnSync(
      process.execPath,
      [
        cli,
        "--repo",
        dir,
        "--no-login",
        "--project",
        PROJECT,
        "--reference",
        REF_A,
        "--name",
        "docs",
      ],
      { encoding: "utf8", env },
    );
    expect(ok.status).toBe(0);
    expect(readJson(dir, ".cboard.json").references).toHaveLength(1);
    const bad = spawnSync(
      process.execPath,
      [cli, "--repo", dir, "--no-login", "--reference", REF_B],
      { encoding: "utf8", env },
    );
    expect(bad.status).toBe(2);
    expect(bad.stderr).toContain("--name");
  });
});

describe("headers.js <reference>", () => {
  it("prints the reference token, never the main token or CBOARD_PAT", () => {
    const dir = repo();
    run(dir, { references: twoRefs });
    mkdirSync(join(dir, ".local"), { recursive: true });
    writeFileSync(join(dir, ".local", "cboard.pat"), "main-token\n");
    const env = { CBOARD_PAT: "env-token" };
    const none = headersResult(env, dir, import.meta.url, "docs");
    expect(none.code).toBe(1);
    expect(none.stderr).toContain(".cboard/ref-docs.token");
    expect(JSON.stringify(none)).not.toMatch(/main-token|env-token/);
    writeFileSync(join(dir, ".cboard", "ref-docs.token"), "ref-token\n");
    expect(headersResult(env, dir, import.meta.url, "docs")).toEqual({
      code: 0,
      stdout: '{"Authorization":"Bearer ref-token"}',
    });
    expect(headersResult(env, dir, import.meta.url, "nope").code).toBe(1);
    expect(headersResult(env, dir, import.meta.url).stdout).toContain("main-token");
  });
});

/** A fake API: each token maps to the projects it can see and its whoami; routes by bearer token. */
function fakeApi(
  tokens: Record<string, { projects: { id: string; title: string }[]; readOnly: boolean }>,
) {
  return ((_url: string, init: { body: string; headers: Record<string, string> }) => {
    const token = (init.headers.authorization ?? "").replace("Bearer ", "");
    const spec = tokens[token];
    if (!spec) return Promise.resolve(new Response("{}", { status: 401 }));
    const name = (JSON.parse(init.body) as { params: { name: string } }).params.name;
    const payloads: Record<string, unknown> = {
      list_projects: { data: spec.projects },
      whoami: {
        data: { scopes: ["graph:read"], readOnly: spec.readOnly, project: {} },
      },
      query_graph: { data: { nodes: [], revision: 1 } },
      graph_activity: { data: { revision: 1, items: [] } },
    };
    return Promise.resolve(
      new Response(
        JSON.stringify({
          result: { content: [{ type: "text", text: JSON.stringify(payloads[name]) }] },
        }),
        { status: 200, headers: { "content-type": "application/json" } },
      ),
    );
  }) as unknown as typeof fetch;
}

function connectedWithRefs() {
  const dir = repo();
  run(dir, { references: twoRefs });
  return dir;
}
const mainOnly = { "main-token": { projects: [{ id: PROJECT, title: "Main" }], readOnly: false } };
const env = { CBOARD_PAT: "main-token" };

describe("reference checks", () => {
  it("reports a missing reference token and still checks the main project", async () => {
    const dir = connectedWithRefs();
    const result = await connectCheck(env, dir, { fetchImpl: fakeApi(mainOnly) });
    expect(result.code).toBe(1);
    expect(result.message).toContain("CONNECTED");
    expect(result.message).toContain("reference docs: token missing");
    expect(result.message).toContain("reference platform: token missing");
  });

  it("reports missing membership, a write-capable token and a read-only one", async () => {
    const dir = connectedWithRefs();
    writeFileSync(join(dir, ".cboard", "ref-docs.token"), "docs-token\n");
    writeFileSync(join(dir, ".cboard", "ref-platform.token"), "platform-token\n");
    const fetchImpl = fakeApi({
      ...mainOnly,
      // Not a member of the docs project: the token sees nothing of it.
      "docs-token": { projects: [], readOnly: true },
      "platform-token": { projects: [{ id: REF_B, title: "Platform" }], readOnly: false },
    });
    const result = await connectCheck(env, dir, { fetchImpl });
    expect(result.code).toBe(1);
    expect(result.message).toContain(
      `reference docs: project ${REF_A} is not visible to this token: the project owner must add you as a member`,
    );
    expect(result.message).toContain(
      'reference platform ("Platform"): this token can write; use a graph:read token',
    );

    writeFileSync(join(dir, ".cboard", "ref-docs.token"), "docs-ok\n");
    const fixed = await connectCheck(env, dir, {
      fetchImpl: fakeApi({
        ...mainOnly,
        "docs-ok": { projects: [{ id: REF_A, title: "Docs" }], readOnly: true },
        "platform-token": { projects: [{ id: REF_B, title: "Platform" }], readOnly: true },
      }),
    });
    expect(fixed.code).toBe(0);
    expect(fixed.message).toContain('reference docs ("Docs"): read-only');
    expect(JSON.stringify(fixed)).not.toMatch(/docs-ok|platform-token|main-token/);
  });

  it("the brief lists references with project title and read-only state", async () => {
    const dir = connectedWithRefs();
    writeFileSync(join(dir, ".cboard", "ref-docs.token"), "docs-ok\n");
    const brief = await briefForRoot({
      root: dir,
      env,
      fetchImpl: fakeApi({
        ...mainOnly,
        "docs-ok": { projects: [{ id: REF_A, title: "Docs" }], readOnly: true },
      }),
    });
    expect(brief).toContain("Reference projects (read-only)");
    expect(brief).toContain('- docs: "Docs", read-only');
    expect(brief).toContain("- platform: token missing");
    expect(brief).toContain("never call submit_contribution");
  });

  it("the generated skill says references are read-only", () => {
    const skill = readFileSync(
      join(CBOARD_ROOT, "scripts", "cboard-kit", "skill", "SKILL.md"),
      "utf8",
    );
    expect(skill).toContain("Reference projects (read-only)");
    expect(skill).toContain("cboard-ref-<name>");
    expect(skill).toContain("Never call `submit_contribution` on a reference");
  });
});
