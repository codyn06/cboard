/* eslint-disable @typescript-eslint/no-non-null-assertion -- IDs come from successful fixture writes. */
import { randomBytes } from "node:crypto";
import { spawnSync } from "node:child_process";
import { AccessService, issueAccessToken } from "@cboard/access";
import { newId } from "@cboard/contracts";
import { ContributionService, GraphReader } from "@cboard/graph";
import { migrate } from "@cboard/postgres";
import pg from "pg";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import {
  TABLES,
  compareSummaries,
  copyProject,
  exportProject,
  remapProject,
  summarize,
  verifyCopy,
} from "../../scripts/hosted/copy-project-lib.js";

type Row = Record<string, unknown>;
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

async function database(): Promise<{ owner: pg.Pool; runtime: pg.Pool; url: string }> {
  const name = `cboard_cp_${randomBytes(6).toString("hex")}`;
  await server.query(`CREATE DATABASE ${name} OWNER cboard_migrator`);
  created.push(name);
  await server.query(`REVOKE ALL ON DATABASE ${name} FROM PUBLIC`);
  await server.query(`GRANT CONNECT ON DATABASE ${name} TO cboard_runtime`);
  const url = withDatabase(required("CBOARD_PG_OWNER_URL"), name);
  const owner = new pg.Pool({ connectionString: url, max: 2 });
  const runtime = new pg.Pool({
    connectionString: withDatabase(required("CBOARD_PG_RUNTIME_URL"), name),
    max: 2,
  });
  pools.push(owner, runtime);
  await migrate(owner);
  return { owner, runtime, url };
}

beforeAll(() => {
  server = new pg.Pool({ connectionString: required("CBOARD_PG_ADMIN_URL"), max: 1 });
});

afterAll(async () => {
  for (const pool of pools) await pool.end();
  for (const name of created) await dropDatabaseAfterClose(server, name);
  await server.end();
});

const source = [{ kind: "url" as const, ref: "https://example.org/copy" }];

/** A local-like project: dev owner/editor/viewer, an agent with a PAT, graph revisions, boards. */
async function seedSource(db: { owner: pg.Pool; runtime: pg.Pool }) {
  const project = newId(),
    owner = newId(),
    editor = newId(),
    viewer = newId(),
    agent = newId(),
    grant = newId();
  const o = db.owner;
  await o.query("INSERT INTO projects VALUES($1,'cboard','private',$2)", [project, owner]);
  for (const [user, role] of [
    [owner, "owner"],
    [editor, "editor"],
    [viewer, "viewer"],
  ]) {
    await o.query("INSERT INTO project_members VALUES($1,$2,$3,NULL)", [project, user, role]);
  }
  await o.query("INSERT INTO agent_clients VALUES($1,$2,'dev agent')", [agent, owner]);
  await o.query("INSERT INTO agent_grants VALUES($1,$2,$3,$4,$5,NULL)", [
    grant,
    agent,
    project,
    owner,
    ["graph:read", "graph:contribute", "graph:context"],
  ]);
  const pat = await issueAccessToken(o, grant, new Date(Date.now() + 3600000));
  const access = new AccessService(db.runtime);
  const principal = await access.authenticate(`Bearer ${pat.token}`);
  const service = new ContributionService(db.runtime, access);
  const first = await service.submitContribution(principal, project, {
    contributionId: newId(),
    nodes: [
      {
        ref: "a",
        type: "decision",
        title: "Copy the project once",
        body: "α body",
        aliases: ["cutover"],
        properties: { n: 1.5, nested: { ok: true } },
        provenance: source,
        clientKey: "decision:copy",
      },
      {
        ref: "b",
        type: "task",
        title: "Run the import",
        body: "",
        provenance: source,
        public: true,
      },
    ],
    edges: [{ type: "implements", from: "b", to: "a", provenance: source }],
  });
  expect(first.status).toBe("applied");
  const revised = await service.submitContribution(principal, project, {
    contributionId: newId(),
    revisions: [
      {
        nodeId: first.nodeIds[0]!,
        expectedRevision: 1,
        title: "Copy the project once, then freeze local",
        provenance: source,
      },
    ],
  });
  expect(revised.status).toBe("applied");

  const boards = await o.query<{ id: string; surface: string }>(
    "SELECT id, surface FROM whiteboards WHERE project_id=$1",
    [project],
  );
  const human = boards.rows.find((b) => b.surface === "human")!.id;
  const ai = newId();
  await o.query(
    `INSERT INTO whiteboards(id, project_id, surface, name, created_by, created_by_kind, source_board_ids)
     VALUES ($1,$2,'ai','Agent design',$3,'agent',ARRAY[$4::uuid])`,
    [ai, project, agent, human],
  );
  const element = (board: string, id: string, kind: string, author: string) =>
    o.query(
      `INSERT INTO whiteboard_elements(board_id, element_id, version, version_nonce, data, author_kind,
         author_id, last_editor_kind, last_editor_id, seq)
       VALUES ($1,$2,1,7,$3,$4,$5,$4,$5,0)`,
      [board, id, { type: "rectangle", text: id }, kind, author],
    );
  await element(human, "h1", "human", editor);
  await element(human, "h2", "human", owner);
  await element(ai, "a1", "agent", agent);
  await o.query(
    "UPDATE whiteboard_elements SET version=2, data=$3 WHERE board_id=$1 AND element_id=$2",
    [human, "h1", { type: "rectangle", text: "edited" }],
  );
  const journal = (kind: string, author: string, title: string) =>
    o.query(
      `INSERT INTO journal_entries(id, project_id, journal, author_kind, author_id, kind, title, updated_at)
       VALUES ($1,$2,$3,$4,$5,'note',$6,'2026-01-01T00:00:00Z')`,
      [newId(), project, kind === "agent" ? "ai" : "human", kind, author, title],
    );
  await journal("human", editor, "Editor entry");
  await journal("human", owner, "Owner entry");
  await journal("agent", agent, "Agent entry");
  await o.query(
    `INSERT INTO project_invitations(id, project_id, email, role, invited_by, expires_at)
     VALUES ($1,$2,'x@example.org','viewer',$3, now() + interval '1 day')`,
    [newId(), project, owner],
  );
  return { project, owner, editor, viewer, agent, human, ai };
}

describe("copy a project to a hosted database (#32)", () => {
  it("summarizes rows independently of their order (collations differ between servers)", () => {
    const empty = Object.fromEntries(TABLES.map(({ name }) => [name, [] as Row[]]));
    const rows = [{ element_id: "B" }, { element_id: "a" }];
    const one = summarize({ projectId: "p", tables: { ...empty, whiteboard_elements: rows } });
    const two = summarize({
      projectId: "p",
      tables: { ...empty, whiteboard_elements: [...rows].reverse() },
    });
    expect(two).toEqual(one);
    const changed = summarize({
      projectId: "p",
      tables: { ...empty, whiteboard_elements: [{ element_id: "B" }, { element_id: "c" }] },
    });
    expect(compareSummaries(one, changed)).toEqual([
      "whiteboard_elements: same count, different content",
    ]);
  });

  it("copies once with ids preserved, users remapped and no local access, then is a no-op", async () => {
    const src = await database();
    const dst = await database();
    const s = await seedSource(src);
    const hostedOwner = s.owner; // provision-user keeps the owner's local id
    await dst.owner.query("INSERT INTO users(id, email) VALUES ($1, 'owner@example.org')", [
      hostedOwner,
    ]);

    const dry = await copyProject({
      source: src.owner,
      target: dst.owner,
      projectId: s.project,
      ownerId: hostedOwner,
      dryRun: true,
    });
    expect(dry.outcome).toBe("would-copy");
    expect((await dst.owner.query("SELECT 1 FROM projects")).rows).toHaveLength(0);

    const result = await copyProject({
      source: src.owner,
      target: dst.owner,
      projectId: s.project,
      ownerId: hostedOwner,
    });
    expect(result.outcome).toBe("copied");
    expect(result.droppedUsers.sort()).toEqual([s.editor, s.viewer].sort());
    expect(result.summary["graph_nodes"]!.rows).toBe(3);
    expect(result.summary["graph_edges"]!.rows).toBe(1);
    expect(result.summary["graph_node_public"]!.rows).toBe(1);
    expect(result.summary["whiteboards"]!.rows).toBe(3);
    expect(result.summary["journal_entries"]!.rows).toBe(3);

    expect(
      await verifyCopy({
        source: src.owner,
        target: dst.owner,
        projectId: s.project,
        ownerId: hostedOwner,
      }),
    ).toEqual([]);

    const q = async (sql: string): Promise<Record<string, unknown>[]> =>
      (await dst.owner.query<Record<string, unknown>>(sql, sql.includes("$1") ? [s.project] : []))
        .rows;
    // No default boards were added; sequences and the element log are the source's.
    expect(await q("SELECT count(*)::int n FROM whiteboards WHERE project_id=$1")).toEqual([
      { n: 3 },
    ]);
    const srcSeq = (
      await src.owner.query("SELECT board_id, seq FROM whiteboard_seq ORDER BY board_id")
    ).rows;
    expect(
      await q(
        "SELECT board_id, seq FROM whiteboard_seq WHERE board_id IN (SELECT id FROM whiteboards WHERE project_id=$1) ORDER BY board_id",
      ),
    ).toEqual(srcSeq);
    // The editor's element and log rows now belong to the owner; the agent's are unchanged.
    const authors = await q(
      "SELECT element_id, author_id, last_editor_id FROM whiteboard_elements ORDER BY element_id",
    );
    expect(authors).toEqual([
      { element_id: "a1", author_id: s.agent, last_editor_id: s.agent },
      { element_id: "h1", author_id: hostedOwner, last_editor_id: hostedOwner },
      { element_id: "h2", author_id: hostedOwner, last_editor_id: hostedOwner },
    ]);
    expect(
      (await q("SELECT DISTINCT editor_id FROM whiteboard_element_log ORDER BY 1")).map(
        (r) => r.editor_id,
      ),
    ).toEqual([s.agent, hostedOwner].sort());
    // Journal entries: the editor's now belongs to the owner, the agent's is unchanged, and the
    // source's updated_at is kept (the guard trigger was suspended during the import).
    const journalSql =
      "SELECT title, author_id, extract(epoch FROM updated_at)::text u FROM journal_entries WHERE project_id=$1 ORDER BY title";
    const srcJournal = (await src.owner.query(journalSql, [s.project])).rows as {
      title: string;
      u: string;
    }[];
    expect(await q(journalSql)).toEqual([
      { title: "Agent entry", author_id: s.agent, u: srcJournal[0]!.u },
      { title: "Editor entry", author_id: hostedOwner, u: srcJournal[1]!.u },
      { title: "Owner entry", author_id: hostedOwner, u: srcJournal[2]!.u },
    ]);
    // Owner-only membership; no grants, tokens, clients, invitations or dev users.
    expect(await q("SELECT user_id, role FROM project_members WHERE project_id=$1")).toEqual([
      { user_id: hostedOwner, role: "owner" },
    ]);
    for (const table of ["agent_clients", "agent_grants", "access_tokens", "project_invitations"]) {
      expect((await dst.owner.query(`SELECT 1 FROM ${table}`)).rows).toHaveLength(0);
    }
    expect((await dst.owner.query("SELECT id FROM users")).rows).toEqual([{ id: hostedOwner }]);
    // Triggers are back on: a new project gets its default boards again.
    const next = newId();
    await dst.owner.query("INSERT INTO projects VALUES($1,'later','private',$2)", [
      next,
      hostedOwner,
    ]);
    expect(
      (await dst.owner.query("SELECT 1 FROM whiteboards WHERE project_id=$1", [next])).rows,
    ).toHaveLength(2);

    // The hosted owner reads the copied graph through the normal reader.
    const reader = new GraphReader(dst.runtime, new AccessService(dst.runtime));
    const graph = await reader.queryGraph({ kind: "human", id: hostedOwner }, s.project, {
      text: "freeze local",
    });
    expect(graph.nodes.map((n) => n.title)).toEqual(["Copy the project once, then freeze local"]);
    expect(graph.revision).toBe(2);

    // Re-running against the same source is a no-op.
    const again = await copyProject({
      source: src.owner,
      target: dst.owner,
      projectId: s.project,
      ownerId: hostedOwner,
    });
    expect(again.outcome).toBe("already-copied");

    // After the source moves on, a re-run refuses and writes nothing.
    await src.owner.query(
      `INSERT INTO whiteboard_elements(board_id, element_id, version, version_nonce, data, author_kind,
         author_id, last_editor_kind, last_editor_id, seq)
       VALUES ($1,'h3',1,1,'{}','human',$2,'human',$2,0)`,
      [s.human, s.owner],
    );
    const before = summarize(await exportProject(dst.owner, s.project));
    await expect(
      copyProject({
        source: src.owner,
        target: dst.owner,
        projectId: s.project,
        ownerId: hostedOwner,
      }),
    ).rejects.toThrow(/differs from the source.*whiteboard_elements: expected 4 rows, got 3/);
    expect(summarize(await exportProject(dst.owner, s.project))).toEqual(before);
  });

  it("refuses an unknown human id and a missing owner, writing nothing", async () => {
    const src = await database();
    const dst = await database();
    const s = await seedSource(src);
    const exported = await exportProject(src.owner, s.project);
    const stranger = newId();
    exported.tables["whiteboard_elements"]![0]!["author_kind"] = "human";
    exported.tables["whiteboard_elements"]![0]!["author_id"] = stranger;
    expect(() => remapProject(exported, s.owner)).toThrow(/is not a project member/);

    await expect(
      copyProject({ source: src.owner, target: dst.owner, projectId: s.project, ownerId: s.owner }),
    ).rejects.toThrow(/is not a user in the target/);
    expect((await dst.owner.query("SELECT 1 FROM projects")).rows).toHaveLength(0);
    expect(
      (await dst.owner.query("SELECT 1 FROM pg_trigger WHERE tgenabled='D'")).rows,
    ).toHaveLength(0);
  });

  it("CLI refuses a target URL without verified TLS", () => {
    const run = spawnSync(
      process.execPath,
      ["scripts/hosted/copy-project.js", "--project", newId(), "--owner", newId(), "--dry-run"],
      {
        encoding: "utf8",
        env: {
          ...process.env,
          CBOARD_PG_OWNER_URL: "postgres://u@127.0.0.1:1/a",
          CBOARD_TARGET_URL: "postgres://u:secret@127.0.0.1:2/b",
        },
      },
    );
    expect(run.status).toBe(1);
    expect(run.stderr).toMatch(/sslmode=verify-full/);
    expect(run.stderr).not.toMatch(/secret/);
  });
});
