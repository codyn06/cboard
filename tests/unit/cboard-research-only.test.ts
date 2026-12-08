import { execFileSync, spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { connect } from "../../scripts/cboard-connect.js";
import { briefForRoot, buildBrief } from "../../scripts/cboard-kit/brief.js";
import { connectCheck } from "../../scripts/cboard-kit/connect-check.js";
import { isGitRepo } from "../../scripts/cboard-kit/config.js";

const PROJECT = "11111111-2222-7333-8444-555555555555";
const dirs: string[] = [];
afterEach(() => {
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});
function folder({ git }: { git: boolean }) {
  const dir = mkdtempSync(join(tmpdir(), "cboard-research-"));
  dirs.push(dir);
  if (git) execFileSync("git", ["init", "-q", dir], { stdio: "ignore" });
  return dir;
}
const read = (dir: string, file: string) => readFileSync(join(dir, file), "utf8");
const SYNC_COMMAND = /@codyn06\/cboard\S* sync\b/;
const run = (dir: string) => connect({ repo: dir, project: PROJECT, env: {} });

function fakeMcp(tools: Record<string, unknown>) {
  const calls: string[] = [];
  const fetchImpl = ((_url: string, init: { body: string }) => {
    const name = (JSON.parse(init.body) as { params: { name: string } }).params.name;
    calls.push(name);
    return Promise.resolve(
      new Response(
        JSON.stringify({
          result: {
            content: [{ type: "text", text: JSON.stringify(tools[name] ?? { data: {} }) }],
          },
        }),
        { status: 200, headers: { "content-type": "application/json" } },
      ),
    );
  }) as unknown as typeof fetch;
  return { fetchImpl, calls };
}
const graph = {
  list_projects: { data: [{ id: PROJECT, title: "Research project" }] },
  query_graph: {
    data: {
      nodes: [
        {
          id: "01a1cd03-416e-754c-8ba7-f8f1e56840ac",
          title: "Old finding",
          status: "open",
          graphRevision: 3,
          createdAt: "2020-01-01T00:00:00Z",
          provenance: [{ kind: "repo", commit: "abc1234def5678" }],
        },
      ],
    },
  },
  graph_activity: { data: { revision: 3, items: [] } },
};

describe("research-only folder (no Git repository)", () => {
  it("detects a Git repository only when a .git entry exists at or above the folder", () => {
    expect(isGitRepo(folder({ git: true }))).toBe(true);
    expect(isGitRepo(folder({ git: false }))).toBe(false);
  });

  it("connects: says research-only, offers no sync, and the hooks run without throwing", () => {
    const dir = folder({ git: false });
    const result = run(dir);
    expect(result.code).toBe(0);
    const report = result.lines.join("\n");
    expect(report).toContain("Research-only mode");
    expect(report).toContain("code sync and docs sync are not used");
    expect(report).not.toContain("Sync code nodes");
    expect(report).not.toMatch(SYNC_COMMAND);
    const agents = read(dir, "AGENTS.md");
    expect(agents).not.toMatch(SYNC_COMMAND);
    expect(agents).not.toContain("lag HEAD");
    expect(agents).toContain("research-only");
    expect(run(dir).changed).toEqual([]);
    const env = { ...process.env, CBOARD_PAT: "", CBOARD_GRAPH_URL: "" };
    for (const hook of ["connect-check.js", "brief.js"]) {
      const out = spawnSync(process.execPath, [join(dir, ".cboard", hook)], {
        cwd: dir,
        encoding: "utf8",
        env,
      });
      expect(out.stderr).not.toContain("ERR_MODULE_NOT_FOUND");
      expect(out.stderr).not.toContain("Error:");
    }
  });

  it("a Git repository still gets the sync instructions", () => {
    const dir = folder({ git: true });
    const report = run(dir).lines.join("\n");
    expect(report).toContain("Sync code nodes");
    expect(report).not.toContain("Research-only");
    expect(read(dir, "AGENTS.md")).toMatch(SYNC_COMMAND);
  });

  it("check states research-only mode when connected, and not in a repository", async () => {
    const fetchImpl = fakeMcp(graph).fetchImpl;
    const research = folder({ git: false });
    run(research);
    const checked = await connectCheck({ CBOARD_PAT: "t" }, research, { fetchImpl });
    expect(checked.code).toBe(0);
    expect(checked.message).toContain("CONNECTED");
    expect(checked.message).toContain("research-only mode (no repository");
    expect(checked.message).toContain("sync and docs sync are not used");
    const repo = folder({ git: true });
    run(repo);
    const plain = await connectCheck({ CBOARD_PAT: "t" }, repo, { fetchImpl });
    expect(plain.message).not.toContain("research-only");
  });

  it("the brief never recommends sync or mentions HEAD lag, and says research-only", async () => {
    const dir = folder({ git: false });
    run(dir);
    const { fetchImpl, calls } = fakeMcp(graph);
    const brief = await briefForRoot({
      root: dir,
      env: { CBOARD_PAT: "t", CBOARD_GRAPH_URL: "" },
      fetchImpl,
    });
    expect(brief).toContain("Research project");
    expect(brief).toContain("research-only");
    expect(brief).not.toMatch(/sync|behind HEAD|Code nodes are at|lag/i);
    // The code-node freshness lookup is skipped entirely.
    expect(calls.filter((c) => c === "query_graph")).toHaveLength(1);
  });

  it("buildBrief in research-only mode drops the code-lag rule", () => {
    const brief = buildBrief({
      project: { id: PROJECT, title: "R" },
      revision: 1,
      status: null,
      activity: [],
      researchOnly: true,
      freshness: { codeCommit: "abc1234def", codeCommitsBehind: 4 },
    });
    expect(brief).not.toMatch(/sync|lag/i);
    expect(brief).toContain("research-only");
  });
});

describe("integration branch wording (#140)", () => {
  it("the brief rule and AGENTS block do not hard-code main", () => {
    const brief = buildBrief({
      project: { id: PROJECT, title: "R" },
      revision: 1,
      status: null,
      activity: [],
    });
    expect(brief).toContain("integration branch");
    expect(brief).not.toMatch(/\bmain\b/);
    const dir = folder({ git: true });
    run(dir);
    expect(read(dir, "AGENTS.md")).not.toMatch(/\bmain\b/);
  });
});

describe("connect report", () => {
  it("lists each changed file once, including .gitignore (#152)", () => {
    const dir = folder({ git: true });
    const first = run(dir);
    expect(new Set(first.changed).size).toBe(first.changed.length);
    expect(first.changed.filter((f) => f === ".gitignore")).toHaveLength(1);
    const listed = first.lines[0]?.split("\n").filter((l) => l.trim() === ".gitignore");
    expect(listed).toHaveLength(1);
    expect(read(dir, ".gitignore")).toBe(
      ".local/cboard.pat\n.cboard/latest-version.json\n.cboard/brief-cache.json\n",
    );
    expect(run(dir).changed).toEqual([]);
  });

  it("the no-token text separates members' three scopes from viewers' read-only access (#129)", () => {
    const text = run(folder({ git: true })).lines.join("\n");
    const line = text.split("\n").find((l) => l.startsWith("No token yet")) ?? "";
    expect(line).toContain("members choose graph:read, graph:contribute, graph:context");
    expect(line).toContain("viewers are read-only (graph:read only)");
    // Balanced parentheses: the sentence used to end with an unmatched ")".
    expect(line.split("(").length).toBe(line.split(")").length);
  });
});
