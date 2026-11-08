/* eslint-disable @typescript-eslint/no-non-null-assertion -- IDs come from successful fixture writes. */
// #33 graph cutover: local contributions made after the hosted copy are replayed onto the
// hosted graph through submit_contribution, and the two graphs then match.
import { randomBytes } from "node:crypto";
import { AccessService, issueAccessToken } from "@cboard/access";
import { newId } from "@cboard/contracts";
import { ContributionService, GraphReader } from "@cboard/graph";
import { migrate } from "@cboard/postgres";
import pg from "pg";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { copyProject } from "../../scripts/hosted/copy-project-lib.js";
import {
  compareGraphs,
  loadContributions,
  readGraph,
  replay,
} from "../../scripts/hosted/replay-graph-lib.js";
import { dropDatabaseAfterClose } from "./harness.js";

function required(name: string): string {
  const value = process.env[name];
  if (!value) throw new Error(`${name} is required`);
  return value;
}

function withDatabase(url: string, database: string): string {
  const parsed = new URL(url);
  parsed.pathname = `/${database}`;
  return parsed.toString();
}

let server: pg.Pool;
const created: string[] = [];
const pools: pg.Pool[] = [];

async function database(): Promise<{ owner: pg.Pool; runtime: pg.Pool }> {
  const name = `cboard_rg_${randomBytes(6).toString("hex")}`;
  await server.query(`CREATE DATABASE ${name} OWNER cboard_migrator`);
  created.push(name);
  await server.query(`REVOKE ALL ON DATABASE ${name} FROM PUBLIC`);
  await server.query(`GRANT CONNECT ON DATABASE ${name} TO cboard_runtime`);
  const owner = new pg.Pool({
    connectionString: withDatabase(required("CBOARD_PG_OWNER_URL"), name),
    max: 2,
  });
  const runtime = new pg.Pool({
    connectionString: withDatabase(required("CBOARD_PG_RUNTIME_URL"), name),
    max: 2,
  });
  pools.push(owner, runtime);
  await migrate(owner);
  return { owner, runtime };
}

beforeAll(() => {
  server = new pg.Pool({ connectionString: required("CBOARD_PG_ADMIN_URL"), max: 1 });
});

afterAll(async () => {
  for (const pool of pools) await pool.end();
  for (const name of created) await dropDatabaseAfterClose(server, name);
  await server.end();
});

const source = [{ kind: "url" as const, ref: "https://example.org/replay" }];
const repo = (line: number) => [
  {
    kind: "repo" as const,
    repo: "codyn06/cboard",
    commit: "a".repeat(40),
    path: "src/x.ts",
    startLine: line,
    endLine: line,
  },
];

/** An agent with the cutover scopes for `user` in `project`, on one database. */
async function agent(db: { owner: pg.Pool; runtime: pg.Pool }, project: string, user: string) {
  const client = newId(),
    grant = newId();
  await db.owner.query("INSERT INTO agent_clients VALUES($1,$2,'agent')", [client, user]);
  await db.owner.query("INSERT INTO agent_grants VALUES($1,$2,$3,$4,$5,NULL)", [
    grant,
    client,
    project,
    user,
    ["graph:read", "graph:contribute", "graph:context"],
  ]);
  const pat = await issueAccessToken(db.owner, grant, new Date(Date.now() + 3600000));
  const access = new AccessService(db.runtime);
  const principal = await access.authenticate(`Bearer ${pat.token}`);
  return {
    principal,
    service: new ContributionService(db.runtime, access),
    reader: new GraphReader(db.runtime, access),
  };
}

type Agent = Awaited<ReturnType<typeof agent>>;

/** The MCP read tools readGraph uses, answered by the in-process reader. */
function reads(a: Agent) {
  return (name: string, args: Record<string, unknown>): Promise<unknown> => {
    const project = args.project_id as string;
    const cursor = args.cursor as string | undefined;
    if (name === "query_graph")
      return a.reader.queryGraph(a.principal, project, {
        includeInactive: true,
        limit: args.limit as number,
        ...(cursor ? { cursor } : {}),
      });
    if (name === "query_graph_edges")
      return a.reader.queryEdges(
        a.principal,
        project,
        undefined,
        cursor,
        args.limit as number,
        true,
      );
    throw new Error(`unexpected tool ${name}`);
  };
}

async function head(db: { owner: pg.Pool }, project: string) {
  const r = await db.owner.query<{ revision: string }>(
    "SELECT revision::text FROM graph_sequences WHERE project_id=$1",
    [project],
  );
  return Number(r.rows[0]!.revision);
}

describe("replay local graph changes onto the hosted graph (#33 cutover)", () => {
  it("replays in order with remapped ids, matches, and is idempotent", async () => {
    const local = await database();
    const hosted = await database();
    const project = newId(),
      owner = newId();
    await local.owner.query("INSERT INTO projects VALUES($1,'cboard','private',$2)", [
      project,
      owner,
    ]);
    await local.owner.query("INSERT INTO project_members VALUES($1,$2,'owner',NULL)", [
      project,
      owner,
    ]);
    const l = await agent(local, project, owner);

    // Before the hosted copy: a status node, a code file and an edge between them.
    const base = await l.service.submitContribution(l.principal, project, {
      contributionId: "base",
      nodes: [
        { ref: "s", type: "status_update", title: "Status", body: "v1", provenance: source },
        {
          ref: "f",
          type: "file",
          title: "src/x.ts",
          namespace: "code",
          clientKey: "file:src/x.ts",
          // Kept through a revision that omits them (an omitted field resets them on the server).
          properties: { sha256: "abc" },
          aliases: ["x.ts"],
          provenance: repo(1),
        },
      ],
      edges: [{ type: "mentions", from: "s", to: "f", provenance: source }],
    });
    expect(base.status).toBe("applied");
    const [status, file] = base.nodeIds as [string, string];
    const edge = base.edgeIds[0]!;

    await hosted.owner.query("INSERT INTO users(id, email) VALUES ($1, 'owner@example.org')", [
      owner,
    ]);
    const copy = await copyProject({
      source: local.owner,
      target: hosted.owner,
      projectId: project,
      ownerId: owner,
    });
    expect(copy.outcome).toBe("copied");
    const after = await head(local, project);

    // After the copy, locally: a new decision, a status revision that names it, a new edge
    // from it, a code revision, an edge revision and a withdrawal.
    const decision = await l.service.submitContribution(l.principal, project, {
      contributionId: "decision-after-copy",
      nodes: [
        {
          ref: "d",
          type: "decision",
          title: "Cut over",
          body: "Replay, then switch.",
          status: "accepted",
          aliases: ["cutover"],
          properties: { n: 1 },
          provenance: source,
        },
        { ref: "t", type: "task", title: "Doomed task", provenance: source },
      ],
      edges: [{ type: "answers", from: "d", to: status, provenance: source }],
    });
    expect(decision.status).toBe("applied");
    const [decisionId, taskId] = decision.nodeIds as [string, string];
    const answersEdge = decision.edgeIds[0]!;
    const revised = await l.service.submitContribution(l.principal, project, {
      contributionId: "status-after-copy",
      revisions: [
        {
          nodeId: status,
          expectedRevision: 1,
          body: `v2: see decision ${decisionId}`,
          status: "in_progress",
          provenance: [{ kind: "node", ref: decisionId }],
        },
        {
          nodeId: taskId,
          expectedRevision: 1,
          lifecycle: "withdrawn",
          reason: "Not needed",
          provenance: source,
        },
        {
          nodeId: file,
          expectedRevision: 1,
          properties: { sha256: "abc" },
          aliases: ["x.ts"],
          provenance: repo(2),
        },
      ],
      edgeRevisions: [
        { edgeId: edge, expectedRevision: 1, properties: { why: "moved" }, provenance: source },
        { edgeId: answersEdge, expectedRevision: 1, provenance: [{ kind: "node", ref: taskId }] },
      ],
    });
    expect(revised.status).toBe("applied");

    const contributions = await loadContributions(local.owner, project, after);
    expect(contributions.map((c) => c.id)).toEqual(["decision-after-copy", "status-after-copy"]);

    // The hosted graph is at the copy's revision and differs before the replay.
    const h = await agent(hosted, project, owner);
    expect(await head(hosted, project)).toBe(after);
    const localGraph = await readGraph(reads(l), project);
    expect(compareGraphs(localGraph, await readGraph(reads(h), project), new Map())).not.toEqual(
      [],
    );

    const submit = (payload: unknown) =>
      h.service.submitContribution(h.principal, project, payload);
    const first = await replay(contributions, submit);
    expect(first.map.size).toBe(3); // two nodes and one edge were created by the replay
    expect(first.map.get(decisionId)).not.toBe(decisionId);
    expect(await head(hosted, project)).toBe(after + 2);

    const hostedGraph = await readGraph(reads(h), project);
    expect(compareGraphs(localGraph, hostedGraph, first.map)).toEqual([]);
    const hostedStatus = hostedGraph.nodes.find((n) => n.id === status)!;
    expect(hostedStatus.body).toBe(`v2: see decision ${first.map.get(decisionId)!}`);
    expect(hostedStatus.provenance).toEqual([{ kind: "node", ref: first.map.get(decisionId) }]);
    expect(hostedGraph.nodes.find((n) => n.id === file)).toMatchObject({
      revision: 2,
      properties: { sha256: "abc" },
      aliases: ["x.ts"],
    });

    // A second run returns the stored receipts: same ids, nothing applied.
    const second = await replay(contributions, submit);
    expect([...second.map]).toEqual([...first.map]);
    expect(await head(hosted, project)).toBe(after + 2);

    // Any later hosted change shows up as a difference.
    await h.service.submitContribution(h.principal, project, {
      contributionId: "hosted-only",
      revisions: [{ nodeId: status, expectedRevision: 2, title: "Changed", provenance: source }],
    });
    expect(compareGraphs(localGraph, await readGraph(reads(h), project), first.map)).toEqual([
      `node ${status} differs in provenance, revision, title`,
    ]);
  });

  it("stops at a contribution the target refuses", async () => {
    const contributions = [{ id: "c1", revision: 2, nodes: [], edges: [] }];
    await expect(
      replay(contributions, () =>
        Promise.resolve({
          status: "returned",
          conflicts: [{ code: "STALE_REVISION" }],
          nodeIds: [],
          edgeIds: [],
        }),
      ),
    ).rejects.toThrow("c1 was returned: STALE_REVISION");
  });
});
