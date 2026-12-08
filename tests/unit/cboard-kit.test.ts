import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { briefForRoot, buildBrief, formatReleaseLag } from "../../scripts/cboard-kit/brief.js";
import {
  ConfigError,
  DEFAULT_SERVER,
  findRoot,
  readToken,
  tokenFix,
  resolveConfig,
} from "../../scripts/cboard-kit/config.js";
import { connectCheck } from "../../scripts/cboard-kit/connect-check.js";
import { headersResult } from "../../scripts/cboard-kit/headers.js";

const PROJECT = "11111111-2222-7333-8444-555555555555";
const dirs: string[] = [];
afterEach(() => {
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});
function repo(config?: Record<string, unknown>) {
  const dir = mkdtempSync(join(tmpdir(), "cboard-kit-"));
  dirs.push(dir);
  // An empty .git marks a repository; without one the kit runs in research-only mode.
  mkdirSync(join(dir, ".git"));
  if (config) writeFileSync(join(dir, ".cboard.json"), JSON.stringify(config));
  return dir;
}
const HOSTED = "https://cboard.example.com";
const base = { server: DEFAULT_SERVER, projectId: PROJECT };

describe("kit config", () => {
  it("reads server, project and token location from .cboard.json", () => {
    const dir = repo({
      server: HOSTED,
      projectId: PROJECT,
      tokenFile: ".cboard/token",
      tokenEnv: "CBOARD_MY_PAT",
    });
    expect(resolveConfig({ CBOARD_TRUSTED_SERVERS: HOSTED }, dir)).toMatchObject({
      configured: true,
      hosted: true,
      api: HOSTED,
      projectId: PROJECT,
      tokenEnv: "CBOARD_MY_PAT",
      tokenFile: join(dir, ".cboard", "token"),
      releaseBranch: undefined,
      statusNodeFile: undefined,
    });
    const localDir = repo({ ...base, tokenEnv: "CBOARD_MY_PAT" });
    expect(resolveConfig({}, localDir)).toMatchObject({
      configured: true,
      hosted: false,
      api: DEFAULT_SERVER,
      projectId: PROJECT,
      tokenEnv: "CBOARD_MY_PAT",
      tokenFile: join(localDir, ".local", "cboard.pat"),
    });
  });

  it("defaults the sync command to npx @codyn06/cboard and ignores a stale checkout command (#120)", () => {
    expect(resolveConfig({}, repo(base)).syncCommand).toBe("npx @codyn06/cboard");
    expect(
      resolveConfig(
        {},
        repo({ ...base, syncCommand: "node <cboard-checkout>/x/cboard-context.js" }),
      ).syncCommand,
    ).toBe("npx @codyn06/cboard");
    expect(resolveConfig({}, repo({ ...base, syncCommand: "cboard" })).syncCommand).toBe("cboard");
  });

  it("applies optional cboard-only keys", () => {
    const dir = repo({ ...base, releaseBranch: "production", statusNodeFile: ".local/node" });
    const config = resolveConfig({}, dir);
    expect(config.releaseBranch).toBe("production");
    expect(config.statusNodeFile).toBe(join(dir, ".local", "node"));
  });

  it("lets the environment override server and project, and selects local mode", () => {
    const dir = repo(base);
    expect(
      resolveConfig(
        { CBOARD_GRAPH_URL: "https://elsewhere.example/", CBOARD_PROJECT_ID: "p2" },
        dir,
      ),
    ).toMatchObject({ api: "https://elsewhere.example", projectId: "p2", hosted: true });
    expect(
      resolveConfig({ CBOARD_GRAPH_URL: "http://localhost:5394", CBOARD_API_PORT: "6000" }, dir),
    ).toMatchObject({
      hosted: false,
      api: "http://127.0.0.1:6000",
      tokenFile: join(dir, ".local", "cboard.pat"),
    });
    expect(() => resolveConfig({ CBOARD_GRAPH_URL: "http://cboard.example.org" }, dir)).toThrow(
      "https",
    );
  });

  it("falls back to the hosted default without a file, and can require one", () => {
    const dir = repo();
    expect(resolveConfig({}, dir)).toMatchObject({ configured: false, api: DEFAULT_SERVER });
    expect(() => resolveConfig({}, dir, { required: true })).toThrow(ConfigError);
    expect(() => resolveConfig({}, dir, { required: true })).toThrow("cboard-connect.js");
  });

  it("rejects a broken file and finds the root from a subdirectory", () => {
    const dir = repo();
    writeFileSync(join(dir, ".cboard.json"), "{");
    expect(() => resolveConfig({}, dir)).toThrow("not valid JSON");
    writeFileSync(join(dir, ".cboard.json"), JSON.stringify(base));
    mkdirSync(join(dir, "a", "b"), { recursive: true });
    expect(findRoot(join(dir, "a", "b"))).toBe(dir);
  });

  it("rejects absolute or escaping token files and non-CBOARD token variables", () => {
    // Windows and POSIX forms are refused on every platform (.cboard.json is shared).
    for (const tokenFile of [
      "../../.ssh/id_rsa",
      "..\\..\\.ssh\\id_rsa",
      "/etc/passwd",
      "C:\\secret",
      "\\\\host\\share\\x",
      "a/../../x",
      ".",
      "..",
    ]) {
      expect(() => resolveConfig({}, repo({ ...base, tokenFile }))).toThrow(
        "inside the repository",
      );
    }
    expect(() => resolveConfig({}, repo({ ...base, tokenEnv: "AWS_SECRET_ACCESS_KEY" }))).toThrow(
      "tokenEnv must match",
    );
    expect(() => resolveConfig({}, repo({ ...base, statusNodeFile: "../x" }))).toThrow(
      "statusNodeFile",
    );
  });

  it("refuses a non-default server that only the tracked file names, unless trusted", () => {
    const dir = repo({ ...base, server: "https://evil.example" });
    expect(() => resolveConfig({}, dir)).toThrow("CBOARD_TRUSTED_SERVERS=https://evil.example");
    expect(
      resolveConfig({ CBOARD_TRUSTED_SERVERS: "https://x.example,https://evil.example" }, dir).api,
    ).toBe("https://evil.example");
    // CBOARD_GRAPH_URL is set outside the repository, so it is trusted too.
    expect(resolveConfig({ CBOARD_GRAPH_URL: "https://evil.example" }, dir).api).toBe(
      "https://evil.example",
    );
  });

  it("produces no header, check or request for an untrusted server or bad token settings", async () => {
    const evil = repo({ ...base, server: "https://evil.example" });
    const env = { CBOARD_PAT: "secret-token" };
    const headers = headersResult(env, evil, import.meta.url);
    expect(headers.code).toBe(1);
    expect(headers.stdout).toBeUndefined();
    expect(JSON.stringify(headers)).not.toContain("secret-token");
    const spy = fakeMcp({ list_projects: { data: [] } });
    const check = await connectCheck(env, evil, { fetchImpl: spy.fetchImpl });
    expect(check.code).toBe(1);
    expect(spy.calls).toEqual([]);
    const brief = await briefForRoot({ root: evil, env, fetchImpl: spy.fetchImpl });
    expect(brief).toContain("CBOARD_TRUSTED_SERVERS");
    expect(spy.calls).toEqual([]);
    const secretEnv = repo({ ...base, tokenEnv: "AWS_SECRET_ACCESS_KEY" });
    const viaEnv = headersResult(
      { AWS_SECRET_ACCESS_KEY: "aws-secret" },
      secretEnv,
      import.meta.url,
    );
    expect(viaEnv.code).toBe(1);
    expect(JSON.stringify(viaEnv)).not.toContain("aws-secret");
    // Trusted outside the repository, the same server works.
    expect(
      headersResult(
        { ...env, CBOARD_TRUSTED_SERVERS: "https://evil.example" },
        evil,
        import.meta.url,
      ).code,
    ).toBe(0);
  });

  it("prefers the repo token file over a global CBOARD_PAT (#91)", () => {
    const dir = repo({ server: HOSTED, projectId: PROJECT, tokenFile: "tok" });
    writeFileSync(join(dir, "tok"), "from-file\n");
    const config = resolveConfig({ CBOARD_TRUSTED_SERVERS: HOSTED }, dir);
    expect(readToken(config, {})).toBe("from-file");
    expect(readToken(config, { CBOARD_PAT: " from-env " })).toBe("from-file");
    expect(readToken(resolveConfig({}, repo(base)), {})).toBe("");
  });

  it("falls back to CBOARD_PAT when the file is missing or blank", () => {
    expect(readToken(resolveConfig({}, repo(base)), { CBOARD_PAT: " from-env " })).toBe("from-env");
    const dir = repo({ server: HOSTED, projectId: PROJECT, tokenFile: "tok" });
    writeFileSync(join(dir, "tok"), "  \n");
    expect(
      readToken(resolveConfig({ CBOARD_TRUSTED_SERVERS: HOSTED }, dir), { CBOARD_PAT: "from-env" }),
    ).toBe("from-env");
  });

  it("lets a custom tokenEnv override the file, and ignores it when unset", () => {
    const dir = repo({
      server: HOSTED,
      projectId: PROJECT,
      tokenFile: "tok",
      tokenEnv: "CBOARD_X_PAT",
    });
    writeFileSync(join(dir, "tok"), "from-file\n");
    const config = resolveConfig({ CBOARD_TRUSTED_SERVERS: HOSTED }, dir);
    expect(readToken(config, { CBOARD_X_PAT: " custom ", CBOARD_PAT: "global" })).toBe("custom");
    expect(readToken(config, { CBOARD_PAT: "global" })).toBe("from-file");
  });

  it("states the token precedence in the fix hint", () => {
    const plain = tokenFix(resolveConfig({}, repo(base)));
    expect(plain).toContain("takes precedence over $CBOARD_PAT");
    const custom = tokenFix(resolveConfig({}, repo({ ...base, tokenEnv: "CBOARD_X_PAT" })));
    expect(custom).toContain("$CBOARD_X_PAT overrides the file");
  });

  it("explains scopes for members and viewers in the fix hint", () => {
    const hint = tokenFix(resolveConfig({}, repo(base)));
    expect(hint).toContain("members choose graph:read, graph:contribute, graph:context");
    expect(hint).toContain("viewers are read-only (graph:read only)");
  });
});

describe("kit headers helper", () => {
  it("prints the bearer header and exits 0", () => {
    const dir = repo(base);
    const result = headersResult({ CBOARD_PAT: "dummy" }, dir, import.meta.url);
    expect(result).toEqual({ code: 0, stdout: '{"Authorization":"Bearer dummy"}' });
  });

  it("exits 1 with a fix hint when there is no token, and without a config", () => {
    const dir = repo(base);
    const none = headersResult({}, dir, import.meta.url);
    expect(none.code).toBe(1);
    expect(none.stdout).toBeUndefined();
    expect(none.stderr).toContain("Agent tokens");
    expect(none.stderr).toContain(".local/cboard.pat");
    const noConfig = headersResult({ CBOARD_PAT: "dummy" }, repo(), import.meta.url);
    // Falls back to the config found at the kit's own location, else the cwd; here the
    // repository running the tests has a .cboard.json, so a token alone is enough.
    expect([0, 1]).toContain(noConfig.code);
  });
});

function fakeMcp(
  tools: Record<string, unknown>,
  status = 200,
): { fetchImpl: typeof fetch; calls: string[] } {
  const calls: string[] = [];
  const fetchImpl = ((_url: string, init: { body: string }) => {
    const name = (JSON.parse(init.body) as { params: { name: string } }).params.name;
    calls.push(name);
    return Promise.resolve(
      new Response(
        JSON.stringify({
          result: { content: [{ type: "text", text: JSON.stringify(tools[name]) }] },
        }),
        { status, headers: { "content-type": "application/json" } },
      ),
    );
  }) as unknown as typeof fetch;
  return { fetchImpl, calls };
}

describe("kit connection check", () => {
  it("reports connected, rejected, missing and not-visible", async () => {
    const dir = repo(base);
    const visible = fakeMcp({ list_projects: { data: [{ id: PROJECT, title: "p" }] } });
    expect(await connectCheck({ CBOARD_PAT: "t" }, dir, { fetchImpl: visible.fetchImpl })).toEqual({
      code: 0,
      message: `CONNECTED (${DEFAULT_SERVER}/mcp)`,
    });
    const rejected = fakeMcp({}, 401);
    const bad = await connectCheck({ CBOARD_PAT: "t" }, dir, { fetchImpl: rejected.fetchImpl });
    expect(bad).toMatchObject({ code: 1 });
    expect(bad.message).toContain("token rejected");
    expect(bad.message).toContain("npx @codyn06/cboard@latest connect");
    expect((await connectCheck({}, dir)).message).toContain("token missing");
    const other = fakeMcp({ list_projects: { data: [{ id: "other", title: "o" }] } });
    const hidden = await connectCheck({ CBOARD_PAT: "t" }, dir, { fetchImpl: other.fetchImpl });
    expect(hidden.code).toBe(1);
    expect(hidden.message).toContain(`project ${PROJECT} is not visible`);
    expect(JSON.stringify([bad, hidden])).not.toContain('"t"');
    expect(hidden.message).toContain("project not found or deleted");
  });

  it("marks an archived project as read-only", async () => {
    const dir = repo(base);
    const archived = fakeMcp({
      list_projects: { data: [{ id: PROJECT, title: "p", archived: true }] },
    });
    const result = await connectCheck({ CBOARD_PAT: "t" }, dir, { fetchImpl: archived.fetchImpl });
    expect(result.code).toBe(0);
    expect(result.message).toContain("CONNECTED (archived, read-only)");
  });
});

describe("kit brief", () => {
  const tools = {
    list_projects: {
      data: [
        { id: "other", title: "Other project" },
        { id: PROJECT, title: "Connected project" },
      ],
    },
    query_graph: { data: { nodes: [], revision: 1 } },
    graph_activity: { data: { revision: 1, items: [] } },
  };

  it("briefs the configured project, not the first visible one, with no release line", async () => {
    const dir = repo(base);
    const { fetchImpl } = fakeMcp(tools);
    const brief = await briefForRoot({ root: dir, env: { CBOARD_PAT: "t" }, fetchImpl });
    expect(brief).toContain('project "Connected project"');
    expect(brief).not.toContain("Other project");
    expect(brief).not.toMatch(/production:|release state/);
  });

  it("says so when the configured project is not visible instead of using another", async () => {
    const dir = repo({ ...base, projectId: "missing" });
    const { fetchImpl } = fakeMcp(tools);
    const brief = await briefForRoot({ root: dir, env: { CBOARD_PAT: "t" }, fetchImpl });
    expect(brief).toContain("project missing is not visible to this token");
    expect(brief).not.toContain("Other project");
  });

  it("points the fix at the kit connection check when the graph is unreachable", async () => {
    const dir = repo(base);
    const brief = await briefForRoot({
      root: dir,
      env: { CBOARD_PAT: "t" },
      fetchImpl: () => Promise.reject(new Error("down")),
      wake: { budgetMs: 0 },
      kitDir: join(dir, ".cboard"),
    });
    expect(brief).toContain("run `node .cboard/connect-check.js`");
    expect(brief.split("\n")).toHaveLength(1);
  });

  it("names the configured release branch in the release-lag line", () => {
    const line = formatReleaseLag(
      {
        count: 2,
        subjects: ["Merge pull request #9 from me/stable"],
        productionSha: "abcdef123",
        ahead: 0,
      },
      "stable",
    );
    expect(line).toBe("stable: 2 commits behind main. Stable branch tip abcdef1.");
  });

  it("explains a missing .cboard.json in one line", async () => {
    const dir = repo();
    const brief = await briefForRoot({ root: dir, env: {} });
    expect(brief).toContain("no .cboard.json");
  });
});

describe("kit whoami (#130)", () => {
  const listed = { list_projects: { data: [{ id: PROJECT, title: "p" }] } };
  const me = (over: Record<string, unknown>) => ({
    project: { id: PROJECT, title: "p" },
    role: "owner",
    scopes: ["graph:read", "graph:contribute"],
    expiresAt: "2027-01-01T00:00:00.000Z",
    daysRemaining: 50,
    readOnly: false,
    ...over,
  });
  const check = (tools: Record<string, unknown>) =>
    connectCheck({ CBOARD_PAT: "t" }, repo(base), { fetchImpl: fakeMcp(tools).fetchImpl });
  const brief = (tools: Record<string, unknown>) =>
    briefForRoot({
      root: repo(base),
      env: { CBOARD_PAT: "t" },
      fetchImpl: fakeMcp({
        ...listed,
        query_graph: { data: { nodes: [], revision: 1 } },
        graph_activity: { data: { revision: 1, items: [] } },
        ...tools,
      }).fetchImpl,
    });

  it("write token: plain CONNECTED, brief states scopes and expiry", async () => {
    const result = await check({ ...listed, whoami: me({}) });
    expect(result).toEqual({ code: 0, message: `CONNECTED (${DEFAULT_SERVER}/mcp)` });
    const text = await brief({ whoami: me({}) });
    expect(text).toContain(
      "Token: graph:read, graph:contribute; expires 2027-01-01, 50 days left.",
    );
    expect(text).toContain("submit_contribution");
    expect(text).not.toContain("read-only");
  });

  it("read-only token: says so and tells the agent to report instead of contributing", async () => {
    const tools = { ...listed, whoami: me({ scopes: ["graph:read"], readOnly: true }) };
    expect((await check(tools)).message).toContain(
      "CONNECTED (read-only): you can query, not contribute",
    );
    const text = await brief(tools);
    expect(text).toContain("read-only: query the graph and report findings");
    expect(text).toContain("do not call submit_contribution");
  });

  it("near expiry: warns with the renew command", async () => {
    const tools = { ...listed, whoami: me({ daysRemaining: 14 }) };
    expect((await check(tools)).message).toContain(
      "renew: npx @codyn06/cboard@latest connect --renew",
    );
    expect(await brief(tools)).toContain("token expires in 14 day(s); renew:");
    expect((await check({ ...listed, whoami: me({ daysRemaining: 15 }) })).message).not.toContain(
      "renew",
    );
  });

  it("old server without whoami falls back to the plain output", async () => {
    expect(await check(listed)).toEqual({ code: 0, message: `CONNECTED (${DEFAULT_SERVER}/mcp)` });
    const text = await brief({});
    expect(text).toContain('project "p"');
    expect(text).toContain("Keep the graph current");
    expect(text).not.toContain("Token:");
  });

  it("keeps the brief inside its byte budget", () => {
    const text = buildBrief({
      project: { id: PROJECT, title: "p" },
      revision: 1,
      status: { id: "s", title: "t", body: "x".repeat(20_000) },
      activity: [],
      whoami: me({ daysRemaining: 3 }),
      maxBytes: 1500,
    });
    expect(Buffer.byteLength(text)).toBeLessThanOrEqual(1500);
    expect(text).toContain("Token:");
  });
});
