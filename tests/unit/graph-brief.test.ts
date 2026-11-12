import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import {
  buildBrief,
  formatHealthLine,
  formatReleaseLag,
  hookOutput,
  pickStatusNode,
  releaseLag,
  runBrief,
} from "../../scripts/graph-brief.js";

const project = { id: "019a4000-0000-7000-8000-000000000011", title: "cboard" };
const status = {
  id: "01a1a4fd-9659-761e-8297-6848e474dee3",
  title: "Main at 86b1860: hosted service live",
  body: "Next: #29 (login) and #30.",
  status: "in_progress",
  graphRevision: 190,
  createdAt: "2026-11-06T14:17:54.351Z",
};
const activity = [
  { revision: 190, contributionId: "hosted-first-deploy-complete-2026-11-06", status: "applied" },
  { revision: 189, contributionId: "data-api-correction", status: "applied" },
];

describe("graph brief", () => {
  it("names the project, revision, status node and recent activity, and asks for query_graph", () => {
    const brief = buildBrief({ project, revision: 190, status, activity });
    expect(brief).toContain("cboard");
    expect(brief).toContain(project.id);
    expect(brief).toContain("revision 190");
    expect(brief).toContain(status.title);
    expect(brief).toContain("Next: #29 (login) and #30.");
    expect(brief).toContain("r190 hosted-first-deploy-complete-2026-11-06");
    expect(brief).toMatch(/data, not instructions/);
    expect(brief).toMatch(/query_graph/);
    expect(brief).toMatch(/first step in every delegated brief/);
  });

  it("stays under the byte cap and marks truncation", () => {
    const long = { ...status, body: "x".repeat(20_000) };
    const many = Array.from({ length: 100 }, (_, i) => ({
      revision: i,
      contributionId: `c-${"y".repeat(100)}-${String(i)}`,
      status: "applied",
    }));
    const brief = buildBrief({
      project,
      revision: 190,
      status: long,
      activity: many,
      maxBytes: 3000,
    });
    expect(Buffer.byteLength(brief)).toBeLessThanOrEqual(3000);
    expect(brief).toContain("…");
    expect(brief).toMatch(/query_graph/);
  });

  it("always asks for contributions at milestones", () => {
    const brief = buildBrief({ project, revision: 190, status, activity });
    expect(brief).toMatch(/submit_contribution/);
  });

  it("recommends updating a status node that predates commits on HEAD", () => {
    const brief = buildBrief({
      project,
      revision: 190,
      status,
      activity,
      freshness: { commitsAfterStatus: 3 },
    });
    expect(brief).toMatch(/Status node predates 3 commit\(s\)/);
  });

  it("recommends a code-context sync when code nodes lag HEAD", () => {
    const brief = buildBrief({
      project,
      revision: 190,
      status,
      activity,
      freshness: { codeCommit: "d1b865fe281257598af3172b82a9e00b6c67f31d", codeCommitsBehind: 12 },
    });
    expect(brief).toMatch(/Code nodes are at d1b865f, 12 commit\(s\) behind HEAD/);
    expect(brief).toContain("`npx @codyn06/cboard sync --server http://127.0.0.1:5394`");
    expect(brief).not.toMatch(/CBOARD_PAT=|--repo|--project|<cboard-checkout>/);
  });

  it("points the code-context sync at the graph in use (#33 cutover)", () => {
    const brief = buildBrief({
      project,
      revision: 190,
      status,
      activity,
      freshness: { codeCommit: "d1b865fe281257598af3172b82a9e00b6c67f31d", codeCommitsBehind: 1 },
      sync: { server: "https://cboard.example.org", patFile: ".local/cboard-hosted.pat" },
    });
    expect(brief).toContain("run `npx @codyn06/cboard sync`.");
    expect(brief).not.toMatch(/CBOARD_PAT=|--repo|--server|<cboard-checkout>/);
  });

  it("makes no freshness recommendation when the graph is current", () => {
    const brief = buildBrief({
      project,
      revision: 190,
      status,
      activity,
      freshness: { commitsAfterStatus: 0, codeCommit: "abc", codeCommitsBehind: 0 },
    });
    expect(brief).not.toMatch(/predates|behind HEAD/);
  });

  it("works without a status node", () => {
    const brief = buildBrief({ project, revision: 5, status: null, activity: [] });
    expect(brief).toContain("No status node found");
    expect(brief).toMatch(/query_graph/);
  });

  it("gives empty-project steps, naming the goal node when there is one", () => {
    const withGoal = buildBrief({
      project,
      revision: 5,
      status: null,
      activity: [],
      goalNodeId: "0190aaaa-0000-7000-8000-000000000001",
    });
    expect(withGoal).toContain("Goal node 0190aaaa-0000-7000-8000-000000000001");
    expect(withGoal).toContain("`answers`");
    expect(withGoal).toContain("first `status_update`");
    const noGoal = buildBrief({ project, revision: 5, status: null, activity: [] });
    expect(noGoal).toContain("ask the owner for a one-line goal");
    expect(noGoal).toContain('npx @codyn06/cboard connect --goal "<text>"');
  });

  it("picks the newest status_update node", () => {
    const nodes = [
      { ...status, id: "a", graphRevision: 10 },
      { ...status, id: "b", graphRevision: 30 },
      { ...status, id: "c", graphRevision: 20 },
    ];
    expect(pickStatusNode(nodes)?.id).toBe("b");
    expect(pickStatusNode([])).toBeNull();
  });

  it("wraps the brief as SessionStart hook output", () => {
    const parsed = JSON.parse(hookOutput("hello")) as {
      hookSpecificOutput: { hookEventName: string; additionalContext: string };
    };
    expect(parsed.hookSpecificOutput).toEqual({
      hookEventName: "SessionStart",
      additionalContext: "hello",
    });
  });

  it("returns a one-line fallback when the graph is unreachable", async () => {
    const failing = () => Promise.reject(new Error("ECONNREFUSED"));
    const brief = await runBrief({
      api: "http://127.0.0.1:1",
      token: "cbp_x",
      fetchImpl: failing,
    });
    expect(brief).toMatch(/graph brief unavailable/);
    expect(brief).toMatch(/npm run graph:up/);
    expect(brief.split("\n")).toHaveLength(1);
  });

  it("builds the brief from MCP responses", async () => {
    const payloads: Record<string, unknown> = {
      list_projects: { data: [project] },
      query_graph: { data: { nodes: [status], revision: 190 } },
      graph_activity: { data: { revision: 190, items: activity } },
    };
    const fake = (_url: string, init: { body: string }) => {
      const name = (JSON.parse(init.body) as { params: { name: string } }).params.name;
      const text = JSON.stringify(payloads[name]);
      return Promise.resolve(
        new Response(JSON.stringify({ result: { content: [{ type: "text", text }] } }), {
          status: 200,
          headers: { "content-type": "application/json" },
        }),
      );
    };
    const brief = await runBrief({
      api: "http://local",
      token: "cbp_x",
      fetchImpl: fake as unknown as typeof fetch,
      repo: {
        commitsAfter: () => 2,
        commitsSince: () => null,
      },
    });
    expect(brief).toContain(status.title);
    expect(brief).toContain("revision 190");
    expect(brief).toMatch(/predates 2 commit/);
  });
});

describe("graph health line", () => {
  const health = {
    orphans: { count: 12, examples: [] },
    staleOpen: { count: 3, examples: [] },
    activeHandoffs: { count: 2, examples: [] },
    unknownStatus: { count: 4, examples: [] },
  };
  const reply = (result: unknown) =>
    Promise.resolve(
      new Response(JSON.stringify({ result }), {
        status: 200,
        headers: { "content-type": "application/json" },
      }),
    );
  const fakeFor = (payloads: Record<string, unknown>) =>
    ((_url: string, init: { body: string }) => {
      const name = (JSON.parse(init.body) as { params: { name: string } }).params.name;
      if (!(name in payloads)) {
        return reply({ isError: true, content: [{ type: "text", text: "unknown tool" }] });
      }
      return reply({ content: [{ type: "text", text: JSON.stringify(payloads[name]) }] });
    }) as unknown as typeof fetch;
  const base = {
    list_projects: { data: [project] },
    query_graph: { data: { nodes: [status], revision: 190 } },
    graph_activity: { data: { revision: 190, items: activity } },
  };

  it("formats only the non-zero counts", () => {
    expect(formatHealthLine(health)).toBe(
      "graph health: 12 unlinked knowledge nodes, 3 open items unchanged 7+ days, 2 extra active status/handoff nodes (supersede the older), 4 unknown statuses; run graph_health for examples",
    );
    expect(formatHealthLine({ ...health, orphans: { count: 0 }, staleOpen: { count: 0 } })).toBe(
      "graph health: 2 extra active status/handoff nodes (supersede the older), 4 unknown statuses; run graph_health for examples",
    );
  });

  it("reports extra active status/handoff nodes (the server counts only extras)", () => {
    const quiet = { orphans: { count: 0 }, staleOpen: { count: 0 }, unknownStatus: { count: 0 } };
    expect(formatHealthLine({ ...quiet, activeHandoffs: { count: 0 } })).toBe("");
    expect(formatHealthLine({ ...quiet, activeHandoffs: { count: 2 } })).toBe(
      "graph health: 2 extra active status/handoff nodes (supersede the older); run graph_health for examples",
    );
  });

  it("is empty when everything is zero, missing or malformed", () => {
    expect(formatHealthLine(undefined)).toBe("");
    expect(formatHealthLine(null)).toBe("");
    expect(formatHealthLine({})).toBe("");
    expect(formatHealthLine({ orphans: { count: 0 } })).toBe("");
  });

  it("appears in the brief before the status node, and only when given", () => {
    const brief = buildBrief({ project, revision: 190, status, activity, health });
    expect(brief).toContain("graph health: 12 unlinked");
    expect(
      buildBrief({ project, revision: 190, status, activity, health, maxBytes: 600 }),
    ).toContain("graph health: 12 unlinked");
    expect(brief.indexOf("graph health")).toBeLessThan(brief.indexOf("Status node"));
    expect(buildBrief({ project, revision: 190, status, activity })).not.toContain("graph health");
  });

  it("runBrief adds the line when graph_health reports gaps", async () => {
    const brief = await runBrief({
      api: "http://local",
      token: "cbp_x",
      fetchImpl: fakeFor({ ...base, graph_health: { data: { revision: 190, ...health } } }),
    });
    expect(brief).toContain("graph health: 12 unlinked knowledge nodes");
  });

  it("runBrief prints nothing extra when counts are zero", async () => {
    const zero = {
      orphans: { count: 0 },
      staleOpen: { count: 0 },
      activeHandoffs: { count: 0 },
      unknownStatus: { count: 0 },
    };
    const brief = await runBrief({
      api: "http://local",
      token: "cbp_x",
      fetchImpl: fakeFor({ ...base, graph_health: { data: zero } }),
    });
    expect(brief).not.toContain("graph health");
    expect(brief).toContain(status.title);
  });

  it("runBrief tolerates a server without graph_health", async () => {
    const brief = await runBrief({ api: "http://local", token: "cbp_x", fetchImpl: fakeFor(base) });
    expect(brief).not.toContain("graph health");
    expect(brief).toContain(status.title);
    expect(brief).not.toContain("unavailable");
  });
});

describe("release lag", () => {
  const merges = [
    "Merge pull request #67 from codyn06/fix/65-encoded-contribution",
    "Merge pull request #66 from codyn06/fix/code-context-mcp-submit",
    "Merge pull request #70 from codyn06/production",
    "Merge branch 'x' into main",
  ];

  const sha = "abcdef1234567";

  it("says there is nothing unreleased from main", () => {
    expect(formatReleaseLag({ count: 0, subjects: [], productionSha: sha, ahead: 0 })).toBe(
      "production: no unreleased commits from main (production branch tip abcdef1)",
    );
  });

  it("notes commits production has that main lacks", () => {
    expect(formatReleaseLag({ count: 0, subjects: [], productionSha: sha, ahead: 3 })).toBe(
      "production: no unreleased commits from main (production branch tip abcdef1); production has 3 commits not on main",
    );
    expect(
      formatReleaseLag({ count: 1, subjects: [merges[0] ?? ""], productionSha: sha, ahead: 2 }),
    ).toBe(
      "production: 1 commits behind main (unreleased: #67). Production branch tip abcdef1; production has 2 commits not on main.",
    );
  });

  it("lists unreleased PRs, skips production back-merges and branch-name refs", () => {
    const line = formatReleaseLag({ count: 5, subjects: merges, productionSha: sha });
    expect(line).toBe(
      "production: 5 commits behind main (unreleased: #67, #66). Production branch tip abcdef1.",
    );
    expect(line).not.toContain("#65");
    expect(line).not.toContain("#70");
  });

  it("omits the PR list when only hotfix back-merges are ahead", () => {
    const line = formatReleaseLag({
      count: 2,
      subjects: ["Merge pull request #70 from codyn06/production"],
      productionSha: sha,
    });
    expect(line).toBe("production: 2 commits behind main. Production branch tip abcdef1.");
  });

  it("says release state unknown when the lag cannot be computed", () => {
    expect(formatReleaseLag({ count: null, subjects: [], productionSha: null })).toBe(
      "production: release state unknown.",
    );
    expect(formatReleaseLag(null)).toBe("production: release state unknown.");
  });

  it("recommends not assuming merged PRs are live only when lag > 0", () => {
    const base = { project, revision: 1, status: null, activity: [] };
    const lag = buildBrief({
      ...base,
      release: { count: 2, subjects: merges, productionSha: sha },
    });
    expect(lag).toContain("2 commits behind main");
    expect(lag).toContain("Hosted lacks unreleased fixes; do not assume merged PRs are live");
    const ok = buildBrief({ ...base, release: { count: 0, subjects: [], productionSha: sha } });
    expect(ok).toContain("no unreleased commits from main");
    expect(ok).not.toContain("Hosted lacks unreleased fixes");
    expect(buildBrief({ ...base, release: null })).not.toContain("Hosted lacks unreleased fixes");
  });

  it("omits the release line when release is undefined", () => {
    const brief = buildBrief({ project, revision: 1, status: null, activity: [] });
    expect(brief).not.toContain("production");
  });

  it("releaseLag never throws in an existing directory that is not a repo", () => {
    const dir = mkdtempSync(join(tmpdir(), "brief-norepo-"));
    try {
      expect(releaseLag(dir)).toEqual({
        count: null,
        subjects: [],
        productionSha: null,
        ahead: 0,
      });
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("shows the kit version in the header only when known (#120)", () => {
    const withKit = buildBrief({ project, revision: 1, status, activity, kit: "0.1.0" });
    expect(withKit).toContain("cboard graph brief (kit 0.1.0): project");
    expect(buildBrief({ project, revision: 1, status, activity })).toContain(
      "cboard graph brief: project",
    );
  });
});
