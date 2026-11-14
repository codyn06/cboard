/* global process, console */
// ADR 0003 evidence on a DISPOSABLE PostgreSQL instance (never production). Builds realistic
// history by syncing a fixture git repository several times through the real HTTP/MCP stack
// (extract + reconcile), plus knowledge nodes, a document page and boards, then compacts and
// proves the ADR's acceptance clauses. Writes .local/compaction-evidence-<date>.json and prints a
// summary table. Exit code 1 when any clause fails.
//   CBOARD_PG_BIN='C:/Program Files/PostgreSQL/17/bin' node scripts/hosted/compaction-evidence.js
//     [--files 30] [--functions 10] [--commits 8] [--out <path>]
import { execFileSync } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import { mkdirSync, mkdtempSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { isDeepStrictEqual, parseArgs } from "node:util";
import pg from "pg";
import { AccessService, issueAccessToken } from "@cboard/access";
import { newId } from "@cboard/contracts";
import { ContributionService, GraphReader } from "@cboard/graph";
import { createGraphHandler } from "@cboard/mcp";
import { Db, migrate } from "@cboard/postgres";
import { ContextApi, codeConfig, extract, reconcile } from "@codyn06/cboard";
import { createServer } from "../../apps/server/dist/index.js";
import { compareManifest, dumpWithManifest, restoreAndCollect } from "../backup/lib.js";
import { withDisposablePostgres } from "../disposable-postgres.js";
import { dryRunReport } from "./compact-code-history-lib.js";

const { values: args } = parseArgs({
  options: {
    files: { type: "string", default: "30" },
    functions: { type: "string", default: "10" },
    commits: { type: "string", default: "8" },
    out: { type: "string" },
  },
});
const FILES = Number(args.files);
const FUNCTIONS = Number(args.functions);
const COMMITS = Number(args.commits);
const GRAPH_TABLES = [
  "graph_nodes",
  "graph_edges",
  "graph_node_provenance",
  "graph_edge_provenance",
  "graph_node_heads",
  "graph_edge_heads",
  "graph_identities",
  "graph_contributions",
];
const sha = (value) => createHash("sha256").update(JSON.stringify(value)).digest("hex");
const clauses = [];
const clause = (name, pass, detail) => {
  clauses.push({
    clause: name,
    result: pass === null ? "not done" : pass ? "pass" : "fail",
    detail,
  });
  console.log(`${pass === null ? "SKIP" : pass ? "PASS" : "FAIL"}  ${name}`);
};
const git = (cwd, ...a) =>
  execFileSync("git", ["-c", "user.name=evidence", "-c", "user.email=e@example.org", ...a], {
    cwd,
    encoding: "utf8",
    windowsHide: true,
  });

/** A fixture repository whose version `v` shifts lines (and so provenance) in most files. */
function writeVersion(root, v) {
  for (let f = 0; f < FILES; f++) {
    // Files 0..2 disappear from version 4 on and come back at the last version (inactive identity).
    const gone = f < 3 && v >= 4 && v < COMMITS;
    const file = path.join(root, "src", `mod${String(f)}.ts`);
    if (gone) {
      rmSync(file, { force: true });
      continue;
    }
    const shift = (v + f) % 3 === 0 ? v : 0;
    const lines = [];
    for (let k = 0; k < shift; k++) lines.push(`// revision padding ${String(k)}`);
    if (f > 0) lines.push(`import { fn${String(f - 1)}_0 } from "./mod${String(f - 1)}";`);
    for (let k = 0; k < FUNCTIONS; k++) {
      const callee =
        k > 0 ? `fn${String(f)}_${String(k - 1)}(x)` : f > 0 ? `fn${String(f - 1)}_0(x)` : "x";
      lines.push(`export function fn${String(f)}_${String(k)}(x: number): number {`);
      lines.push(`  return ${callee} + ${String(k + (v % 2))};`);
      lines.push("}");
    }
    mkdirSync(path.dirname(file), { recursive: true });
    writeFileSync(file, lines.join("\n") + "\n");
  }
}

const stamp = new Date().toISOString().slice(0, 10);
const outPath = path.resolve(args.out ?? `.local/compaction-evidence-${stamp}.json`);
const evidence = {
  date: new Date().toISOString(),
  fixture: { FILES, FUNCTIONS, COMMITS },
  steps: {},
};

const status = await withDisposablePostgres("evidence", async (env) => {
  const admin = new pg.Pool({ connectionString: env.CBOARD_PG_ADMIN_URL, max: 2 });
  const forDb = (url, db) => url.replace(/\/[^/]*$/, `/${db}`);
  await admin.query("CREATE DATABASE evidence OWNER cboard_migrator");
  await admin.query("REVOKE ALL ON DATABASE evidence FROM PUBLIC");
  await admin.query("GRANT CONNECT ON DATABASE evidence TO cboard_runtime");
  const ownerUrl = forDb(env.CBOARD_PG_OWNER_URL, "evidence");
  const owner = new pg.Pool({ connectionString: ownerUrl, max: 4 });
  const runtime = new pg.Pool({
    connectionString: forDb(env.CBOARD_PG_RUNTIME_URL, "evidence"),
    max: 8,
  });
  await migrate(owner);

  // --- Actors ------------------------------------------------------------------------------
  const ids = { owner: newId(), editor: newId(), viewer: newId(), outsider: newId() };
  for (const [name, id] of Object.entries(ids))
    await owner.query("INSERT INTO users(id,email) VALUES($1,$2)", [id, `${name}@example.org`]);
  const project = newId();
  await owner.query("INSERT INTO projects VALUES($1,'Compaction evidence','public',$2)", [
    project,
    ids.owner,
  ]);
  for (const [name, role] of [
    ["owner", "owner"],
    ["editor", "editor"],
    ["viewer", "viewer"],
  ])
    await owner.query("INSERT INTO project_members VALUES($1,$2,$3,NULL)", [
      project,
      ids[name],
      role,
    ]);
  const agent = newId();
  const grant = newId();
  await owner.query("INSERT INTO agent_clients VALUES($1,$2,'extractor')", [agent, ids.owner]);
  await owner.query(
    "INSERT INTO agent_grants VALUES($1,$2,$3,$4,ARRAY['graph:read','graph:context','graph:contribute'],NULL)",
    [grant, agent, project, ids.owner],
  );
  const pat = await issueAccessToken(owner, grant, new Date(Date.now() + 36e5));
  const access = new AccessService(runtime);
  const principal = await access.authenticate(`Bearer ${pat.token}`);
  const service = new ContributionService(runtime, access);
  const reader = new GraphReader(runtime, access);
  const secret = randomBytes(48);
  const server = createServer({
    db: new Db(runtime),
    sessionSecret: secret,
    handler: createGraphHandler({ pool: runtime, sessionSecret: secret }),
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  const base = `http://127.0.0.1:${String(server.address().port)}`;
  const store = new Map();
  const heads = { get: (k) => store.get(k), set: (k, v) => void store.set(k, v) };
  const cachedApi = () => new ContextApi(base, project, pat.token, { heads });
  const fullApi = () => new ContextApi(base, project, pat.token);

  // --- Knowledge, document page, board -------------------------------------------------------
  const source = [{ kind: "url", ref: "https://example.org/evidence" }];
  const claimContribution = {
    contributionId: newId(),
    nodes: [
      { type: "claim", title: "Retained claim one", body: "k1", provenance: source },
      { type: "claim", title: "Retained claim two", body: "k2", provenance: source },
    ],
  };
  const created = await service.submitContribution(principal, project, claimContribution);
  const [k1, k2] = created.nodeIds;
  for (const n of [1, 2])
    await service.submitContribution(principal, project, {
      contributionId: newId(),
      revisions: [
        { nodeId: k1, expectedRevision: n, body: `k1 body ${String(n)}`, provenance: source },
      ],
    });
  const pageResult = await service.submitContribution(principal, project, {
    contributionId: newId(),
    nodes: [
      {
        ref: "p",
        type: "document_page",
        title: "Product overview",
        body: `Claim one. [[cite:${k1}]]\n\nClaim two. [[cite:${k2}]]`,
        properties: { document: "prd", order: 1, overview: true },
        provenance: source,
      },
    ],
    edges: [
      { type: "derived_from", from: "p", to: k1, provenance: source },
      { type: "derived_from", from: "p", to: k2, provenance: source },
    ],
  });
  if (pageResult.status !== "applied") throw new Error("document page fixture was not applied");
  await owner.query(
    "INSERT INTO whiteboards(id,project_id,surface,name,created_by,created_by_kind) VALUES($1,$2,'human','Evidence board',$3,'human')",
    [newId(), project, ids.owner],
  );

  // --- Realistic code history ------------------------------------------------------------------
  const work = mkdtempSync(path.join(tmpdir(), "cboard-evidence-"));
  const root = path.join(work, "repo");
  mkdirSync(root);
  git(root, "init", "-q", "-b", "main");
  git(root, "config", "core.autocrlf", "false");
  git(root, "remote", "add", "origin", "https://example.org/evidence/fixture.git");
  // Syncs the committed HEAD as it is (no new commit): the repository node records the commit,
  // so a new commit alone legitimately revises it; "same commit" checks must not make one.
  const syncHead = async (api = cachedApi()) => {
    const snapshot = await extract(root, [], codeConfig(root));
    return { snapshot, result: await reconcile(api, snapshot, snapshot.namespace) };
  };
  const syncVersion = async (v, api = cachedApi()) => {
    writeVersion(root, v);
    git(root, "add", "-A");
    git(root, "commit", "-q", "--allow-empty", "-m", `version ${String(v)}`);
    return syncHead(api);
  };
  const syncLog = [];
  let namespace = "";
  for (let v = 1; v < COMMITS; v++) {
    const t0 = Date.now();
    const { snapshot, result } = await syncVersion(v);
    namespace = snapshot.namespace;
    syncLog.push({
      version: v,
      nodes: snapshot.nodes.length,
      edges: snapshot.edges.length,
      contributions: result.contributions,
      ms: Date.now() - t0,
    });
    console.log(`sync v${String(v)}: ${JSON.stringify(syncLog.at(-1))}`);
  }
  evidence.syncLog = syncLog;

  // --- Capture helpers --------------------------------------------------------------------------
  const principals = {
    owner: { kind: "human", id: ids.owner },
    editor: { kind: "human", id: ids.editor },
    viewer: { kind: "human", id: ids.viewer },
    outsider: { kind: "human", id: ids.outsider },
    anonymous: { kind: "anonymous" },
  };
  async function readAll(p, query) {
    const nodes = new Map();
    const edges = new Map();
    let cursor;
    let revision = 0;
    for (let i = 0; i < 400; i++) {
      const page = await reader.queryGraph(p, project, {
        limit: 200,
        incidentEdges: true,
        ...query,
        ...(cursor ? { cursor } : {}),
      });
      revision = page.revision;
      for (const n of page.nodes) nodes.set(n.id, n);
      for (const e of page.edges) edges.set(e.id, e);
      if (!page.nextCursor) break;
      cursor = page.nextCursor;
    }
    const by = (a, b) => (a.id < b.id ? -1 : a.id > b.id ? 1 : 0);
    return { revision, nodes: [...nodes.values()].sort(by), edges: [...edges.values()].sort(by) };
  }
  async function captureReads() {
    const out = {};
    for (const [name, p] of Object.entries(principals)) {
      const member = ["owner", "editor", "viewer"].includes(name);
      const main = await readAll(p, { includeInactive: member });
      const docs = await readAll(p, { layers: ["documents"], includeInactive: member });
      out[name] = {
        mainHash: sha(main),
        docsHash: sha(docs),
        revision: main.revision,
        nodes: main.nodes.length,
        edges: main.edges.length,
        codeNodes: main.nodes.filter((n) => n.layer === "project_context").length,
        codeEdges: main.edges.length,
        documentNodes: docs.nodes.filter((n) => n.type === "document_page").length,
      };
    }
    return out;
  }
  const q = async (db, sql) => (await db.query(sql)).rows;
  async function captureState(db = owner) {
    return {
      receipts: sha(
        await q(
          db,
          "SELECT id,actor_id,digest,receipt,graph_revision FROM graph_contributions ORDER BY id",
        ),
      ),
      identities: sha(
        await q(db, "SELECT id,namespace,client_key FROM graph_identities ORDER BY 1,2,3"),
      ),
      nodeHeads: sha(
        await q(
          db,
          `SELECT n.* , (SELECT jsonb_agg(p.locator ORDER BY p.ordinal) FROM graph_node_provenance p WHERE p.project_id=n.project_id AND p.id=n.id AND p.revision=n.revision) AS prov
          FROM graph_node_heads h JOIN graph_nodes n USING (project_id,id,revision) ORDER BY n.id`,
        ),
      ),
      edgeHeads: sha(
        await q(
          db,
          `SELECT e.*, (SELECT jsonb_agg(p.locator ORDER BY p.ordinal) FROM graph_edge_provenance p WHERE p.project_id=e.project_id AND p.id=e.id AND p.revision=e.revision) AS prov
          FROM graph_edge_heads h JOIN graph_edges e USING (project_id,id,revision) ORDER BY e.id`,
        ),
      ),
      whiteboards: sha(
        await q(db, "SELECT id,project_id,surface,name FROM whiteboards ORDER BY id"),
      ),
      knowledgeHistory: sha(
        await q(
          db,
          "SELECT id,revision,title,body FROM graph_nodes WHERE namespace NOT LIKE 'code:%' ORDER BY id,revision",
        ),
      ),
    };
  }
  const counts = async (db = owner) =>
    Object.fromEntries(
      await Promise.all(
        GRAPH_TABLES.map(async (t) => [
          t,
          Number((await db.query(`SELECT count(*) n FROM ${t}`)).rows[0].n),
        ]),
      ),
    );
  const sizes = async (db = owner) => ({
    ...Object.fromEntries(
      (
        await db.query(
          `SELECT relname, pg_total_relation_size(oid)::bigint AS bytes FROM pg_class
            WHERE relname = ANY($1) AND relkind = 'r'`,
          [GRAPH_TABLES],
        )
      ).rows.map((r) => [r.relname, Number(r.bytes)]),
    ),
    graphTotal: Number(
      (
        await db.query(
          `SELECT sum(pg_total_relation_size(oid))::bigint s FROM pg_class WHERE relname = ANY($1) AND relkind='r'`,
          [GRAPH_TABLES],
        )
      ).rows[0].s,
    ),
    database: Number(
      (await db.query("SELECT pg_database_size(current_database())::bigint s")).rows[0].s,
    ),
  });
  const dumpBytes = async (label) => {
    const file = path.join(work, `${label}.dump`);
    const manifest = await dumpWithManifest({ url: ownerUrl, file });
    return { file, bytes: statSync(file).size, manifest };
  };
  const syncCheck = async (label, api) => {
    const before = await counts();
    const { result } = await syncHead(api);
    const after = await counts();
    const added = after.graph_nodes - before.graph_nodes + (after.graph_edges - before.graph_edges);
    return { label, contributions: result.contributions, addedRevisions: added };
  };

  // --- Before ---------------------------------------------------------------------------------------
  // Prime the head cache so the cached sync after compaction starts from a populated mirror.
  const primed = await syncCheck("prime-cache-before", cachedApi());
  const before = {
    reads: await captureReads(),
    state: await captureState(),
    counts: await counts(),
    sizes: await sizes(),
    primed,
  };
  await owner.query("VACUUM ANALYZE");
  before.sizesVacuumed = await sizes();
  const backupBefore = await dumpBytes("before");
  const gapBefore = await reader.changedSince(principals.owner, project, 0);
  const replayBefore = await service.submitContribution(principal, project, claimContribution);
  evidence.before = {
    ...before,
    backupBytes: backupBefore.bytes,
    retentionGap: gapBefore.retentionGap ?? null,
  };

  // --- Compaction ------------------------------------------------------------------------------------
  const client = await owner.connect();
  let report;
  try {
    report = await dryRunReport(client, [project]);
  } finally {
    client.release();
  }
  const fnDry = (
    await owner.query("SELECT cboard_compact_code_history($1,$2,true) r", [ids.owner, project])
  ).rows[0].r;
  const countsPre = await counts();
  const exec = (
    await owner.query("SELECT cboard_compact_code_history($1,$2,false) r", [ids.owner, project])
  ).rows[0].r;
  const countsPost = await counts();
  const sizesAfterDelete = await sizes();
  await owner.query(
    "VACUUM (ANALYZE) graph_nodes, graph_edges, graph_node_provenance, graph_edge_provenance",
  );
  const sizesAfterVacuum = await sizes();
  await owner.query(
    "VACUUM (FULL, ANALYZE) graph_nodes, graph_edges, graph_node_provenance, graph_edge_provenance",
  );
  const sizesAfterFull = await sizes();
  evidence.compaction = {
    report: report.projects[0],
    dependencyChecks: report.dependencyChecks,
    functionDryRun: fnDry,
    executed: exec,
  };

  // --- After ----------------------------------------------------------------------------------------
  const after = { reads: await captureReads(), state: await captureState(), counts: countsPost };
  const replayAfter = await service.submitContribution(principal, project, claimContribution);
  const gapAfter = await reader.changedSince(principals.owner, project, 0);
  const boundary = gapAfter.retentionGap?.boundaryRevision;
  const atBoundary = await reader.changedSince(principals.owner, project, boundary ?? 0);
  const anonGap = await reader.changedSince(principals.anonymous, project, 0);
  const second = (
    await owner.query("SELECT cboard_compact_code_history($1,$2,false) r", [ids.owner, project])
  ).rows[0].r;
  evidence.after = { ...after, retentionGap: gapAfter.retentionGap ?? null, secondRun: second };

  const readsEqual = Object.keys(principals).every(
    (n) =>
      before.reads[n].mainHash === after.reads[n].mainHash &&
      before.reads[n].docsHash === after.reads[n].docsHash,
  );
  clause(
    "Identical current node/edge reads (owner, editor, viewer, outsider, anonymous)",
    readsEqual,
    Object.fromEntries(
      Object.keys(principals).map((n) => [
        n,
        {
          nodes: after.reads[n].nodes,
          edges: after.reads[n].edges,
          codeNodes: after.reads[n].codeNodes,
          documentNodes: after.reads[n].documentNodes,
          same: before.reads[n].mainHash === after.reads[n].mainHash,
        },
      ]),
    ),
  );
  const r = after.reads;
  clause(
    "Access boundaries preserved (members see code, outsider/anonymous see none, documents public)",
    readsEqual &&
      r.owner.codeNodes > 0 &&
      r.owner.codeNodes === r.editor.codeNodes &&
      r.editor.codeNodes === r.viewer.codeNodes &&
      r.outsider.codeNodes === 0 &&
      r.anonymous.codeNodes === 0 &&
      r.anonymous.documentNodes === 1,
    { codeNodesByRole: Object.fromEntries(Object.keys(r).map((n) => [n, r[n].codeNodes])) },
  );
  const stateEqual = Object.keys(before.state).every((k) => before.state[k] === after.state[k]);
  clause("Identical heads, identities, contributions, knowledge history, boards", stateEqual, {
    compared: Object.keys(before.state),
  });
  clause(
    "Identical contribution replay receipts",
    isDeepStrictEqual(replayBefore, created) &&
      isDeepStrictEqual(replayAfter, created) &&
      before.state.receipts === after.state.receipts,
    { replayStatus: replayAfter.status },
  );
  clause(
    "Dry run read-only and function agree",
    report.projects[0].totals.nodeRevisions === fnDry.nodeRevisions &&
      report.projects[0].totals.edgeRevisions === fnDry.edgeRevisions &&
      countsPre.graph_nodes === before.counts.graph_nodes &&
      exec.nodeRevisions === fnDry.nodeRevisions,
    {
      dependencyChecks: report.dependencyChecks,
      removedNodes: exec.nodeRevisions,
      removedEdges: exec.edgeRevisions,
    },
  );
  clause("Idempotent second run", second.nodeRevisions === 0 && second.edgeRevisions === 0, second);
  clause(
    "Explicit retention gap below the boundary, none at it, none for readers without code access",
    Boolean(gapAfter.retentionGap) &&
      !atBoundary.retentionGap &&
      !before.retentionGap &&
      !anonGap.retentionGap &&
      gapBefore.retentionGap === undefined,
    { gap: gapAfter.retentionGap, before: gapBefore.retentionGap ?? null },
  );

  // Full and cached code sync after compaction, same commit: no unexpected revisions.
  const cachedSame = await syncCheck("cached sync, same commit", cachedApi());
  const fullSame = await syncCheck("full sync, same commit (no cache)", fullApi());
  clause(
    "Cached code sync after compaction succeeds with no new revisions",
    cachedSame.contributions === 0 && cachedSame.addedRevisions === 0,
    cachedSame,
  );
  clause(
    "Full code sync after compaction succeeds with no new revisions",
    fullSame.contributions === 0 && fullSame.addedRevisions === 0,
    fullSame,
  );

  // Inactive identity revival: files 0..2 were removed at version 4; the last version restores them.
  const inactiveBefore = Number(
    (
      await owner.query(
        "SELECT count(*) n FROM graph_node_heads h JOIN graph_nodes n USING(project_id,id,revision) WHERE n.namespace=$1 AND n.lifecycle<>'active'",
        [namespace],
      )
    ).rows[0].n,
  );
  const idsBefore = sha(
    await q(owner, "SELECT id,namespace,client_key FROM graph_identities ORDER BY 1,2,3"),
  );
  const reviveCounts = await counts();
  const revived = await syncVersion(COMMITS, cachedApi());
  const reviveAfter = await counts();
  const inactiveAfter = Number(
    (
      await owner.query(
        "SELECT count(*) n FROM graph_node_heads h JOIN graph_nodes n USING(project_id,id,revision) WHERE n.namespace=$1 AND n.lifecycle<>'active'",
        [namespace],
      )
    ).rows[0].n,
  );
  const idsAfter = sha(
    await q(owner, "SELECT id,namespace,client_key FROM graph_identities ORDER BY 1,2,3"),
  );
  const again = await syncCheck("sync revived version again", fullApi());
  clause(
    "Inactive identity revived after compaction with stable ids",
    inactiveBefore > 0 &&
      inactiveAfter === 0 &&
      revived.result.contributions > 0 &&
      idsBefore === idsAfter &&
      again.contributions === 0,
    {
      inactiveBefore,
      inactiveAfter,
      identitiesUnchanged: idsBefore === idsAfter,
      contributions: revived.result.contributions,
      addedNodeRevisions: reviveAfter.graph_nodes - reviveCounts.graph_nodes,
      addedEdgeRevisions: reviveAfter.graph_edges - reviveCounts.graph_edges,
      resync: again,
    },
  );
  const gapLater = await reader.changedSince(principals.owner, project, boundary ?? 0);
  clause(
    "Scans from the boundary stay complete after later syncs",
    !gapLater.retentionGap && gapLater.changes.length > 0,
    { changes: gapLater.changes.length },
  );

  // Backup and restore of the compacted database.
  const stateNow = await captureState();
  const readsNow = await captureReads();
  const backupAfter = await dumpBytes("after");
  let restoreDetail;
  let restoreOk = false;
  try {
    const restored = await restoreAndCollect({
      adminUrl: forDb(env.CBOARD_PG_ADMIN_URL, "postgres"),
      database: "evidence_restored",
      file: backupAfter.file,
    });
    const problems = compareManifest(backupAfter.manifest, restored);
    const restoredOwner = new pg.Pool({
      connectionString: forDb(env.CBOARD_PG_OWNER_URL, "evidence_restored"),
      max: 2,
    });
    const restoredRuntime = new pg.Pool({
      connectionString: forDb(env.CBOARD_PG_RUNTIME_URL, "evidence_restored"),
      max: 4,
    });
    try {
      const stateRestored = await captureState(restoredOwner);
      const restoredReader = new GraphReader(restoredRuntime, new AccessService(restoredRuntime));
      const read = async (p) => {
        const nodes = new Map();
        const edges = new Map();
        let cursor;
        for (let i = 0; i < 400; i++) {
          const page = await restoredReader.queryGraph(p, project, {
            limit: 200,
            incidentEdges: true,
            includeInactive: true,
            ...(cursor ? { cursor } : {}),
          });
          for (const n of page.nodes) nodes.set(n.id, n);
          for (const e of page.edges) edges.set(e.id, e);
          if (!page.nextCursor) break;
          cursor = page.nextCursor;
        }
        return { nodes: [...nodes.values()].length, edges: [...edges.values()].length };
      };
      const restoredCounts = await counts(restoredOwner);
      const gapRestored = await restoredReader.changedSince(principals.owner, project, 0);
      const sameState = Object.keys(stateNow).every((k) => stateNow[k] === stateRestored[k]);
      const sameCounts = JSON.stringify(restoredCounts) === JSON.stringify(await counts());
      const ownerRead = await read(principals.owner);
      restoreOk =
        problems.length === 0 &&
        sameState &&
        sameCounts &&
        ownerRead.nodes === readsNow.owner.nodes &&
        Boolean(gapRestored.retentionGap);
      restoreDetail = {
        manifestProblems: problems,
        sameState,
        sameCounts,
        ownerRead,
        retentionGapRestored: gapRestored.retentionGap ?? null,
      };
    } finally {
      await restoredOwner.end();
      await restoredRuntime.end();
    }
  } catch (error) {
    restoreDetail = { error: error instanceof Error ? error.message : String(error) };
  }
  clause(
    "Backup (pg_dump) and restore into a second disposable database succeed with identical state and retention gap",
    restoreOk,
    restoreDetail,
  );

  // Storage.
  const pct = (a, b) => Math.round((1 - b / a) * 1000) / 10;
  evidence.storage = {
    note: "pg_total_relation_size of the eight graph tables (heap + indexes + toast) and pg_database_size, on the disposable database",
    before: before.sizes,
    beforeVacuumAnalyze: before.sizesVacuumed,
    afterDelete: sizesAfterDelete,
    afterVacuum: sizesAfterVacuum,
    afterVacuumFull: sizesAfterFull,
    graphTotalReductionPercentVacuumFull: pct(
      before.sizesVacuumed.graphTotal,
      sizesAfterFull.graphTotal,
    ),
    databaseReductionPercentVacuumFull: pct(before.sizesVacuumed.database, sizesAfterFull.database),
    rowCounts: { before: before.counts, after: countsPost },
    backup: {
      dumpBytesBefore: backupBefore.bytes,
      dumpBytesAfter: backupAfter.bytes,
      reductionPercent: pct(backupBefore.bytes, backupAfter.bytes),
      note: "pg_dump custom format (compressed); production backup egress is not measured here",
    },
  };
  clause(
    "Storage measured: before, after DELETE, after VACUUM, after VACUUM FULL, and dump size",
    sizesAfterFull.graphTotal < before.sizesVacuumed.graphTotal,
    {
      graphTotalBytes: {
        before: before.sizesVacuumed.graphTotal,
        afterDelete: sizesAfterDelete.graphTotal,
        afterVacuum: sizesAfterVacuum.graphTotal,
        afterVacuumFull: sizesAfterFull.graphTotal,
      },
      dumpBytes: { before: backupBefore.bytes, after: backupAfter.bytes },
    },
  );
  clause(
    "Production traffic and Free-limit sustainability",
    null,
    "Not measured: needs the production dry run and a measured backup egress after real maintenance.",
  );

  server.closeAllConnections();
  await new Promise((resolve) => server.close(resolve));
  await Promise.all([owner.end(), runtime.end(), admin.end()]);
  rmSync(work, { recursive: true, force: true });
  return clauses.some((c) => c.result === "fail") ? 1 : 0;
});

evidence.clauses = clauses;
evidence.pass = status === 0;
mkdirSync(path.dirname(outPath), { recursive: true });
writeFileSync(outPath, JSON.stringify(evidence, null, 2));
console.log(`\nEvidence written to ${outPath}`);
console.table(clauses.map((c) => ({ clause: c.clause, result: c.result })));
process.exitCode = status;
