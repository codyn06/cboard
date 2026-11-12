import { randomBytes } from "node:crypto";
import { mkdtempSync, mkdirSync, rmSync, writeFileSync } from "node:fs";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, expect, it } from "vitest";
import { newId, type Uuid } from "@cboard/contracts";
import { createGraphHandler } from "@cboard/mcp";
import { createServer } from "../../apps/server/dist/index.js";
import { briefForRoot } from "../../scripts/cboard-kit/brief.js";
import { connect } from "../../scripts/cboard-connect.js";
import { connectCheck } from "../../scripts/cboard-kit/connect-check.js";
import { headersResult } from "../../scripts/cboard-kit/headers.js";
import { McpError, mcpCall } from "../../scripts/cboard-kit/mcp.js";
import { startApi, type RunningApi } from "./api-helpers.js";
import { World } from "./harness.js";

// #127: a repository reads another project through that project's own graph:read token; the
// server, not the client, refuses a contribution made through it.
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

async function issueToken(user: Uuid, project: string, scopes: string[]) {
  const res = await api.request("POST", `/v1/projects/${project}/tokens`, {
    login: api.login(user),
    body: { label: "reference test", scopes, days: 30 },
  });
  expect(res.status).toBe(201);
  return (res.json as { token: string }).token;
}

it("reads a reference project through its own graph:read token; a contribution through it is rejected", async () => {
  const user = newId();
  await w.owner.query("INSERT INTO users(id,email) VALUES($1,$2)", [user, `${user}@example.org`]);
  const main = await createProject(user, "Reference main");
  const reference = await createProject(user, "Reference docs");
  const mainToken = await issueToken(user, main, ["graph:read", "graph:contribute"]);
  const refToken = await issueToken(user, reference, ["graph:read"]);
  const apiUrl = `http://127.0.0.1:${port}`;

  // The reference project holds a node, written with its own (writable) credentials.
  const writer = await issueToken(user, reference, ["graph:read", "graph:contribute"]);
  const receipt = (await mcpCall({
    api: apiUrl,
    token: writer,
    name: "submit_contribution",
    args: {
      project_id: reference,
      contribution: {
        contributionId: "reference-seed",
        summary: "Seed",
        nodes: [
          {
            ref: "n",
            type: "requirement",
            title: "Docs requirement",
            body: "b",
            status: "req",
            provenance: [{ kind: "contribution", ref: "reference-seed" }],
          },
        ],
      },
    },
  })) as { data: { status: string } };
  expect(receipt.data.status).toBe("applied");

  const dir = mkdtempSync(join(tmpdir(), "cboard-ref-it-"));
  dirs.push(dir);
  writeFileSync(
    join(dir, ".cboard.json"),
    JSON.stringify({ server: "https://cboard.example.org", projectId: main }),
  );
  connect({
    repo: dir,
    project: main,
    env: {},
    references: [{ name: "docs", projectId: reference }],
  });
  mkdirSync(join(dir, ".cboard"), { recursive: true });
  writeFileSync(join(dir, ".cboard", "ref-docs.token"), `${refToken}\n`);
  writeFileSync(join(dir, ".cboard", "token"), `${mainToken}\n`);
  const local = { CBOARD_GRAPH_URL: apiUrl, CBOARD_API_PORT: port };

  // The header helper for the reference sends the reference token only.
  const headers = headersResult(local, dir, import.meta.url, "docs");
  expect(headers.stdout).toBe(JSON.stringify({ Authorization: `Bearer ${refToken}` }));

  // Check and brief see the reference as visible and read-only.
  const check = await connectCheck({ ...local, CBOARD_PAT: mainToken }, dir);
  expect(check.message).toContain('reference docs ("Reference docs"): read-only');
  const brief = await briefForRoot({ root: dir, env: { ...local, CBOARD_PAT: mainToken } });
  expect(brief).toContain('- docs: "Reference docs", read-only');

  // Reading works through the reference token.
  const found = (await mcpCall({
    api: apiUrl,
    token: refToken,
    name: "query_graph",
    args: { project_id: reference, text: "Docs requirement" },
  })) as { data: { nodes: { title: string }[] } };
  expect(found.data.nodes.map((n) => n.title)).toContain("Docs requirement");

  // The server refuses writes through it, and the reference token sees no other project.
  await expect(
    mcpCall({
      api: apiUrl,
      token: refToken,
      name: "submit_contribution",
      args: {
        project_id: reference,
        contribution: {
          contributionId: "reference-write",
          summary: "Should be rejected",
          nodes: [
            {
              ref: "x",
              type: "requirement",
              title: "Nope",
              body: "b",
              status: "req",
              provenance: [{ kind: "contribution", ref: "reference-write" }],
            },
          ],
        },
      },
    }),
  ).rejects.toBeInstanceOf(McpError);
  const refProjects = (await mcpCall({ api: apiUrl, token: refToken, name: "list_projects" })) as {
    data: { id: string }[];
  };
  expect(refProjects.data.map((p) => p.id)).toEqual([reference]);
});
