import { randomBytes } from "node:crypto";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, expect, it } from "vitest";
import { issueAccessToken } from "@cboard/access";
import { newId, type Uuid } from "@cboard/contracts";
import { createGraphHandler } from "@cboard/mcp";
import { createServer } from "../../apps/server/dist/index.js";
import { briefForRoot } from "../../scripts/cboard-kit/brief.js";
import { connect, setGoal } from "../../scripts/cboard-connect.js";
import { mcpCall } from "../../scripts/cboard-kit/mcp.js";
import { connectCheck } from "../../scripts/cboard-kit/connect-check.js";
import { startApi, type RunningApi } from "./api-helpers.js";
import { World } from "./harness.js";

// #78: a repository connected to a project created through POST /v1/projects is briefed from
// that project (by .cboard.json), never from another project the token could see.
let w: World;
let api: RunningApi;
let server: ReturnType<typeof createServer>;
let port: string;
const dirs: string[] = [];
beforeAll(async () => {
  w = await World.create();
  api = await startApi(w);
  const secret = randomBytes(48);
  server = createServer({
    db: w.db,
    sessionSecret: secret,
    handler: createGraphHandler({ pool: w.runtimePool, sessionSecret: secret }),
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  port = String((server.address() as AddressInfo).port);
});
afterAll(async () => {
  for (const dir of dirs) rmSync(dir, { recursive: true, force: true });
  await new Promise<void>((resolve) =>
    server.close(() => {
      resolve();
    }),
  );
  await api.close();
  await w.close();
});

async function createProject(user: Uuid, title: string) {
  const res = await api.request("POST", "/v1/projects", {
    login: api.login(user),
    body: { title },
  });
  expect(res.status).toBe(201);
  return (res.json as { id: string }).id;
}

async function tokenFor(user: Uuid, project: string) {
  const client = newId();
  const grant = newId();
  await w.owner.query("INSERT INTO agent_clients VALUES($1,$2,'connect test')", [client, user]);
  await w.owner.query(
    "INSERT INTO agent_grants VALUES($1,$2,$3,$4,ARRAY['graph:read','graph:contribute','graph:context'],NULL)",
    [grant, client, project, user],
  );
  return (await issueAccessToken(w.owner, grant, new Date(Date.now() + 3600000))).token;
}

// An empty .git marks a repository; `git: false` is a research-only folder.
function connectedRepo(projectId: string, { git = true } = {}) {
  const dir = mkdtempSync(join(tmpdir(), "cboard-connect-it-"));
  dirs.push(dir);
  if (git) mkdirSync(join(dir, ".git"));
  writeFileSync(
    join(dir, ".cboard.json"),
    JSON.stringify({ server: "https://cboard.example.org", projectId, tokenEnv: "CBOARD_PAT" }),
  );
  return dir;
}

it("briefs the project named in .cboard.json, not another project", async () => {
  const user = newId();
  await w.owner.query("INSERT INTO users(id,email) VALUES($1,$2)", [user, `${user}@example.org`]);
  const projectA = await createProject(user, "Connect test A");
  const projectB = await createProject(user, "Connect test B");
  const tokenA = await tokenFor(user, projectA);
  const tokenB = await tokenFor(user, projectB);
  // CBOARD_GRAPH_URL selects the local test API (the env override in .cboard.json resolution).
  const local = {
    CBOARD_GRAPH_URL: `http://127.0.0.1:${port}`,
    CBOARD_API_PORT: port,
  };

  const briefB = await briefForRoot({
    root: connectedRepo(projectB),
    env: { ...local, CBOARD_PAT: tokenB },
  });
  expect(briefB).toContain('project "Connect test B"');
  expect(briefB).toContain(projectB);
  expect(briefB).not.toContain("Connect test A");

  const briefA = await briefForRoot({
    root: connectedRepo(projectA),
    env: { ...local, CBOARD_PAT: tokenA },
  });
  expect(briefA).toContain('project "Connect test A"');
  expect(briefA).not.toContain("Connect test B");

  // The wrong token for the configured project does not fall back to the project it can see.
  const mismatched = await briefForRoot({
    root: connectedRepo(projectA),
    env: { ...local, CBOARD_PAT: tokenB },
  });
  expect(mismatched).toContain(`project ${projectA} is not visible to this token`);
  expect(mismatched).not.toContain("Connect test B");

  expect(
    await connectCheck({ ...local, CBOARD_PAT: tokenB }, connectedRepo(projectB)),
  ).toMatchObject({ code: 0 });
  expect(
    await connectCheck({ ...local, CBOARD_PAT: tokenB }, connectedRepo(projectA)),
  ).toMatchObject({ code: 1 });
});

it("connect --goal creates one goal node, revises it, and the empty-project brief names it", async () => {
  const user = newId();
  await w.owner.query("INSERT INTO users(id,email) VALUES($1,$2)", [user, `${user}@example.org`]);
  const project = await createProject(user, "Goal test");
  const env = {
    CBOARD_GRAPH_URL: `http://127.0.0.1:${port}`,
    CBOARD_API_PORT: port,
    CBOARD_PAT: await tokenFor(user, project),
  };
  const root = connectedRepo(project);
  const goalNodes = async () => {
    const res = (await mcpCall({
      api: `http://127.0.0.1:${port}`,
      token: env.CBOARD_PAT,
      name: "query_graph",
      args: { project_id: project, types: ["requirement"], limit: 50 },
    })) as { data: { nodes: { id: string; title: string }[] } };
    return res.data.nodes.map(({ id, title }) => ({ id, title }));
  };
  const stored = () =>
    (JSON.parse(readFileSync(join(root, ".cboard.json"), "utf8")) as { goalNodeId?: string })
      .goalNodeId;

  // No goal yet: the brief asks for one.
  const empty = await briefForRoot({ root, env });
  expect(empty).toContain("ask the owner for a one-line goal");
  expect(empty).toContain('connect --goal "<text>"');

  const created = await setGoal({ repo: root, goal: "Ship the pilot", env });
  expect(created.action).toBe("created");
  expect(stored()).toBe(created.nodeId);
  expect(await goalNodes()).toEqual([{ id: created.nodeId, title: "Ship the pilot" }]);

  // Same text: nothing changes. Different text: the same node is revised.
  expect(await setGoal({ repo: root, goal: "Ship the pilot", env })).toEqual({
    action: "unchanged",
    nodeId: created.nodeId,
  });
  expect(await setGoal({ repo: root, goal: "Ship the pilot in March", env })).toEqual({
    action: "revised",
    nodeId: created.nodeId,
  });
  expect(await goalNodes()).toEqual([{ id: created.nodeId, title: "Ship the pilot in March" }]);

  // A fresh clone without goalNodeId finds the node instead of creating a second one.
  writeFileSync(
    join(root, ".cboard.json"),
    JSON.stringify({ server: "https://cboard.example.org", projectId: project }),
  );
  expect(await setGoal({ repo: root, goal: "Ship the pilot in March", env })).toEqual({
    action: "unchanged",
    nodeId: created.nodeId,
  });
  expect(stored()).toBe(created.nodeId);

  // Rerunning connect without --goal leaves the goal alone.
  connect({ repo: root, project, env: {} });
  expect(stored()).toBe(created.nodeId);
  expect(await goalNodes()).toHaveLength(1);

  const brief = await briefForRoot({ root, env });
  expect(brief).toContain(`Goal node ${created.nodeId}`);
  expect(brief).toContain("`answers`");
  expect(brief).toContain("first `status_update`");

  const provenance = [{ kind: "url", ref: "https://example.org/project-goal" }];
  const firstSession = (await mcpCall({
    api: `http://127.0.0.1:${port}`,
    token: env.CBOARD_PAT,
    name: "submit_contribution",
    args: {
      project_id: project,
      contribution: {
        contributionId: newId(),
        nodes: [
          {
            ref: "decision",
            type: "decision",
            title: "Use a weekly delivery review",
            status: "accepted",
            provenance,
          },
          {
            ref: "status",
            type: "status_update",
            title: "First session has a linked goal",
            status: "open",
            provenance,
          },
        ],
        edges: [
          { type: "answers", from: "decision", to: created.nodeId, provenance },
          { type: "part_of", from: "status", to: created.nodeId, provenance },
        ],
      },
    },
  })) as { data: { status: string; warnings: { code: string }[] } };
  expect(firstSession.data.status).toBe("applied");
  expect(firstSession.data.warnings).toEqual([]);
  const started = await briefForRoot({ root, env });
  expect(started).toContain("First session has a linked goal");
  expect(started).not.toContain("No status node found");
});

it("a research-only folder (no Git) gets a question goal that decisions answer, and a sync-free brief", async () => {
  const user = newId();
  await w.owner.query("INSERT INTO users(id,email) VALUES($1,$2)", [user, `${user}@example.org`]);
  const project = await createProject(user, "Research goal test");
  const env = {
    CBOARD_GRAPH_URL: `http://127.0.0.1:${port}`,
    CBOARD_API_PORT: port,
    CBOARD_PAT: await tokenFor(user, project),
  };
  const root = connectedRepo(project, { git: false });
  const api = `http://127.0.0.1:${port}`;
  const nodesOf = async (type: string) =>
    (
      (await mcpCall({
        api,
        token: env.CBOARD_PAT,
        name: "query_graph",
        args: { project_id: project, types: [type], limit: 50 },
      })) as { data: { nodes: { id: string; title: string; status: string }[] } }
    ).data.nodes;

  const created = await setGoal({ repo: root, goal: "Does option A scale?", env });
  expect(created.action).toBe("created");
  expect(await nodesOf("requirement")).toEqual([]);
  expect(await nodesOf("question")).toMatchObject([
    { id: created.nodeId, title: "Does option A scale?", status: "open" },
  ]);
  // Same text again finds the question instead of creating a second goal.
  expect(await setGoal({ repo: root, goal: "Does option A scale?", env })).toEqual({
    action: "unchanged",
    nodeId: created.nodeId,
  });

  const provenance = [{ kind: "url", ref: "https://example.org/source" }];
  const firstSession = (await mcpCall({
    api,
    token: env.CBOARD_PAT,
    name: "submit_contribution",
    args: {
      project_id: project,
      contribution: {
        contributionId: newId(),
        nodes: [
          { ref: "decision", type: "decision", title: "A scales", status: "accepted", provenance },
          {
            ref: "status",
            type: "status_update",
            title: "Research started",
            status: "open",
            provenance,
          },
        ],
        edges: [
          { type: "answers", from: "decision", to: created.nodeId, provenance },
          { type: "part_of", from: "status", to: created.nodeId, provenance },
        ],
      },
    },
  })) as { data: { status: string; warnings: { code: string }[] } };
  expect(firstSession.data.status).toBe("applied");
  expect(firstSession.data.warnings).toEqual([]);

  const brief = await briefForRoot({ root, env });
  expect(brief).toContain("Research started");
  expect(brief).toContain("research-only");
  expect(brief).not.toMatch(/sync|behind HEAD|lag/i);
  expect(await connectCheck(env, root)).toMatchObject({ code: 0 });
  expect((await connectCheck(env, root)).message).toContain("research-only mode");
});
