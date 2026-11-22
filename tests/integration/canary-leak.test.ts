/* eslint-disable @typescript-eslint/no-non-null-assertion -- IDs come from asserted fixture contributions. */
// #192 canary leak tests. A unique canary string per content source is seeded into a project, the
// project is made public, and every read path an anonymous client has is replayed. The canaries must
// appear only where the product allows. Publish gate (owner decision 2026-11-22, "opt-in notes"): a
// hand-written node is visible to readers without project context only when marked public, so the
// note canary (not marked) stays hidden and the PUBLISHED canary (marked) shows. Repo-derived and
// project_context nodes are never visible to them. Bounded source excerpts in the code-sync payload
// stay, members-only: the one remaining named test.fails below records that.
import { execFileSync } from "node:child_process";
import { randomBytes } from "node:crypto";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import type { AddressInfo } from "node:net";
import type { Server } from "node:http";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { Client, StreamableHTTPClientTransport } from "@modelcontextprotocol/client";
import { AccessService, issueAccessToken } from "@cboard/access";
import { newId } from "@cboard/contracts";
import { ContributionService } from "@cboard/graph";
import { createGraphHandler } from "@cboard/mcp";
import { ContextApi, extract, reconcile } from "@codyn06/cboard";
import { createServer } from "../../apps/server/dist/index.js";
import { World } from "./harness.js";

const tag = randomBytes(6).toString("hex");
// Alphanumeric only so full-text search tokenises each canary as one word.
const CODE = "canarycode" + tag;
const DOCS = "canarydocs" + tag;
const NOTE = "canarynote" + tag;
const PUBLISHED = "canarypublished" + tag; // a hand-written node marked public
const OTHER = "canaryother" + tag;
// At most five layers per filter (queryFields).
const LAYERS = ["research", "planning", "handoff", "project_context", "documents"];

let w: World;
let server: Server;
let origin: string;
let access: AccessService;
let service: ContributionService;
beforeAll(async () => {
  w = await World.create();
  const secret = randomBytes(48);
  server = createServer({
    db: w.db,
    sessionSecret: secret,
    handler: createGraphHandler({ pool: w.runtimePool, sessionSecret: secret }),
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  origin = "http://127.0.0.1:" + String((server.address() as AddressInfo).port);
  access = new AccessService(w.runtimePool);
  service = new ContributionService(w.runtimePool, access);
});
afterAll(async () => {
  server.closeAllConnections();
  await new Promise<void>((resolve) =>
    server.close(() => {
      resolve();
    }),
  );
  await w.close();
});

const repoAt = (path: string) => [
  {
    kind: "repo" as const,
    repo: "fixture",
    commit: "a".repeat(40),
    path,
    startLine: 1,
    endLine: 2,
  },
];
const url = [{ kind: "url" as const, ref: "https://example.org/canary" }];

interface Seeded {
  project: string;
  token: string;
  human: string;
  ai: string;
  ids: Record<
    | "file"
    | "symbol"
    | "unsourced"
    | "superseded"
    | "docs"
    | "note"
    | "published"
    | "handoff"
    | "pageHidden"
    | "pageVisible",
    string
  >;
  contribution: string;
}

/** One project with a full-scope agent token and canary content of every origin. */
async function seed(
  visibility: "public" | "private",
  canary: { code: string; docs: string; note: string; published: string },
) {
  const project = newId(),
    user = newId(),
    client = newId(),
    grant = newId();
  await w.owner.query("INSERT INTO projects VALUES($1,'canary project',$2,$3)", [
    project,
    visibility,
    user,
  ]);
  await w.owner.query("INSERT INTO project_members VALUES($1,$2,'owner',NULL)", [project, user]);
  await w.owner.query("INSERT INTO agent_clients VALUES($1,$2,'canary')", [client, user]);
  await w.owner.query("INSERT INTO agent_grants VALUES($1,$2,$3,$4,$5,NULL)", [
    grant,
    client,
    project,
    user,
    ["graph:read", "graph:contribute", "graph:context", "board:read"],
  ]);
  const { token } = await issueAccessToken(w.owner, grant, new Date(Date.now() + 3600000));
  const principal = await access.authenticate("Bearer " + token);
  const submit = async (c: Record<string, unknown>) => {
    const r = await service.submitContribution(principal, project, {
      contributionId: newId(),
      ...c,
    });
    expect(r.conflicts, JSON.stringify(r.conflicts)).toEqual([]);
    return r;
  };
  // Code-synced nodes: repository provenance, source excerpt in the body.
  const code = await submit({
    nodes: [
      {
        ref: "f",
        type: "file",
        namespace: "code:canary",
        clientKey: "code:canary:f",
        title: "File src/leak.ts",
        provenance: repoAt("src/leak.ts"),
        properties: { path: canary.code },
      },
      {
        ref: "s",
        type: "symbol",
        namespace: "code:canary",
        clientKey: "code:canary:s",
        title: "src/leak.ts#leak " + canary.code,
        body: 'function leak(){ return "' + canary.code + '"; }',
        provenance: repoAt("src/leak.ts"),
        properties: { note: canary.code },
      },
      // Code layer without repo provenance: still hidden by layer.
      {
        ref: "u",
        type: "file",
        namespace: "code:canary",
        clientKey: "code:canary:u",
        title: "Unsourced file " + canary.code,
        body: canary.code,
        provenance: url,
      },
      // Superseded below: history must stay hidden too (include_inactive).
      {
        ref: "old",
        type: "symbol",
        namespace: "code:canary",
        clientKey: "code:canary:old",
        title: "src/old.ts#old " + canary.code,
        body: canary.code,
        provenance: repoAt("src/old.ts"),
      },
    ],
    edges: [
      { type: "contains", from: "f", to: "s", provenance: repoAt("src/leak.ts") },
      { type: "contains", from: "f", to: "old", provenance: repoAt("src/old.ts") },
    ],
  });
  await submit({
    revisions: [
      {
        nodeId: code.nodeIds[3],
        expectedRevision: 1,
        lifecycle: "superseded",
        reason: "removed",
        provenance: repoAt("src/old.ts"),
      },
    ],
  });
  // Docs-synced node: repository provenance on the document file, text in the body.
  const docs = await submit({
    nodes: [
      {
        ref: "d",
        type: "requirement",
        namespace: "docs:canary",
        clientKey: "docs:canary:d",
        title: "Docs requirement",
        body: "Quoted docs " + canary.docs,
        provenance: repoAt("docs/spec.md"),
      },
    ],
    edges: [
      { type: "references", from: "d", to: code.nodeIds[0], provenance: repoAt("docs/spec.md") },
    ],
  });
  // Hand-written agent nodes: no repository provenance (the #192 gap).
  const hand = await submit({
    nodes: [
      {
        ref: "n",
        type: "decision",
        title: "Decision on caching",
        body: "We keep " + canary.note + " in the cache.",
        provenance: url,
      },
      // The one hand-written node the owner marks public (opt-in notes): the note above stays hidden.
      {
        ref: "pub",
        type: "decision",
        title: "Published decision",
        body: "We publish " + canary.published + " openly.",
        provenance: url,
        public: true,
      },
      {
        ref: "h",
        type: "handoff_note",
        title: "Handoff",
        body: "Next: " + canary.note,
        status: "active",
        provenance: url,
      },
    ],
    edges: [
      // Links into hidden repo-derived nodes: these edges must never be shown.
      { type: "references", from: "n", to: code.nodeIds[1], provenance: url },
      { type: "references", from: "n", to: docs.nodeIds[0], provenance: url },
      { type: "mentions", from: "h", to: "n", provenance: url },
      { type: "mentions", from: "pub", to: "n", provenance: url },
    ],
  });
  // Document pages: one cites the hidden docs node, one cites only the published node. Both are public
  // pages, so the first is hidden by what it cites and the second shows.
  const cite = (id: string) => "[[cite:" + id + "]]";
  const pages = await submit({
    nodes: [
      {
        ref: "p1",
        type: "document_page",
        title: "Overview",
        body: "Prose about the spec. " + cite(docs.nodeIds[0]!),
        properties: { document: "prd", order: 1, overview: true },
        provenance: url,
        public: true,
      },
      {
        ref: "p2",
        type: "document_page",
        title: "Caching",
        body: "Prose about caching. " + cite(hand.nodeIds[1]!),
        properties: { document: "prd", order: 2 },
        provenance: url,
        public: true,
      },
    ],
    edges: [
      { type: "derived_from", from: "p1", to: docs.nodeIds[0], provenance: url },
      { type: "derived_from", from: "p2", to: hand.nodeIds[1], provenance: url },
    ],
  });
  const boards = await w.owner.query<{ id: string; surface: string }>(
    "SELECT id, surface FROM whiteboards WHERE project_id=$1",
    [project],
  );
  const ids = {
    file: code.nodeIds[0]!,
    symbol: code.nodeIds[1]!,
    unsourced: code.nodeIds[2]!,
    superseded: code.nodeIds[3]!,
    docs: docs.nodeIds[0]!,
    note: hand.nodeIds[0]!,
    published: hand.nodeIds[1]!,
    handoff: hand.nodeIds[2]!,
    pageHidden: pages.nodeIds[0]!,
    pageVisible: pages.nodeIds[1]!,
  };
  return {
    project,
    token,
    human: boards.rows.find((r) => r.surface === "human")!.id,
    ai: boards.rows.find((r) => r.surface === "ai")!.id,
    ids,
    contribution: "",
  } satisfies Seeded;
}

interface Read {
  label: string;
  /** HTTP status, or 0 for an MCP call. */
  status: number;
  isError: boolean;
  text: string;
}
type Who = { token?: string };

async function http(who: Who, label: string, path: string): Promise<Read> {
  const res = await fetch(origin + "/v1/graph" + path, {
    headers: who.token ? { authorization: "Bearer " + who.token } : {},
  });
  return { label: "GET " + label, status: res.status, isError: !res.ok, text: await res.text() };
}
async function connect(who: Who) {
  const client = new Client({ name: "canary", version: "1" });
  await client.connect(
    new StreamableHTTPClientTransport(new URL(origin + "/mcp"), {
      ...(who.token ? { requestInit: { headers: { authorization: "Bearer " + who.token } } } : {}),
    }),
  );
  return client;
}
async function tool(client: Client, name: string, args: Record<string, unknown>): Promise<Read> {
  const label = "MCP " + name + " " + JSON.stringify(args);
  try {
    const res = await client.callTool({ name, arguments: args });
    const content = res.content as { type: string; text?: string }[];
    const text = content.map((c) => c.text ?? "").join("\n");
    return { label, status: 0, isError: res.isError === true, text };
  } catch (error) {
    // A protected tool without a token is refused at the transport (HTTP 401), not as a tool result.
    return {
      label,
      status: 0,
      isError: true,
      text: error instanceof Error ? error.message : String(error),
    };
  }
}

/** Every anonymous-capable read path of the HTTP API and the MCP server, against one project. */
async function readEverything(who: Who, s: Seeded, client: Client): Promise<Read[]> {
  const p = s.project;
  const reads: Promise<Read>[] = [];
  const get = (label: string, path: string) => reads.push(http(who, label, path));
  const call = (name: string, args: Record<string, unknown> = {}) =>
    reads.push(tool(client, name, { project_id: p, ...args }));
  const base = "/projects/" + p;
  get("projects", "/projects");
  get("whoami", "/whoami");
  get("project", base);
  const queries = [
    "",
    "?text=" + CODE,
    "?text=" + DOCS,
    "?text=" + NOTE,
    "?text=" + PUBLISHED,
    "?layers=" + LAYERS.join(",") + "&include_inactive=true",
    "?layers=project_context&include_inactive=true",
    "?types=symbol,file,requirement,decision&include_inactive=true",
    "?namespace=code:canary&layers=" + LAYERS.join(","),
    "?namespace=docs:canary&layers=" + LAYERS.join(","),
    "?text=" + NOTE + "&depth=2&layers=" + LAYERS.join(","),
    "?node_id=" + s.ids.note + "&depth=2&direction=both&layers=" + LAYERS.join(","),
    "?node_id=" + s.ids.note + "&depth=2&direction=both&include_inactive=true",
    "?since=0&layers=" + LAYERS.join(","),
    "?derivations=extracted,inferred,ambiguous&layers=" + LAYERS.join(","),
  ];
  for (const q of queries) get("query" + q, base + "/query" + q);
  for (const [name, id] of Object.entries(s.ids)) {
    get("node " + name, base + "/nodes/" + id);
    get("node inactive " + name, base + "/nodes/" + id + "?include_inactive=true");
  }
  get("edges", base + "/edges");
  get("edges inactive", base + "/edges?include_inactive=true&since=0");
  get("edges layers", base + "/edges?layers=" + LAYERS.join(",") + "&include_inactive=true");
  get("edges namespace", base + "/edges?namespace=code:canary&include_inactive=true");
  get("documents", base + "/documents");
  get("document export", base + "/documents/prd/export");
  get("document page hidden", base + "/documents/prd/pages/" + s.ids.pageHidden);
  get("document page visible", base + "/documents/prd/pages/" + s.ids.pageVisible);
  for (const view of ["prd", "research", "plan", "handoff"])
    get("view " + view, base + "/views/" + view);
  get("contribution status", base + "/contributions/" + "canary");

  call("get_project");
  for (const args of [
    { text: CODE },
    { text: DOCS },
    { text: NOTE },
    { text: PUBLISHED },
    { text: CODE, layers: ["project_context"] },
    { text: CODE, layers: LAYERS, include_inactive: true },
    { layers: LAYERS, include_inactive: true },
    { types: ["symbol", "file", "requirement"], include_inactive: true },
    { text: NOTE, depth: 2, layers: LAYERS },
    { node_id: s.ids.note, depth: 2, direction: "both", layers: LAYERS },
    { node_id: s.ids.file, depth: 2, direction: "both", include_inactive: true },
    { since: 0, layers: LAYERS },
    { namespace: "code:canary", layers: LAYERS },
  ])
    call("query_graph", args);
  for (const id of Object.values(s.ids)) {
    call("get_graph_node", { node_id: id });
    call("get_graph_node", { node_id: id, include_inactive: true });
  }
  call("query_graph_edges");
  call("query_graph_edges", { include_inactive: true, since: 0, layers: LAYERS });
  call("query_graph_edges", { namespace: "code:canary", include_inactive: true });
  call("graph_paths", { from: s.ids.note, to: s.ids.symbol, max_depth: 6 });
  call("graph_paths", { from: s.ids.note, to: s.ids.docs, max_depth: 6 });
  call("graph_paths", { from: s.ids.handoff, to: s.ids.file, max_depth: 6 });
  call("graph_changed_since", { revision: 0 });
  call("graph_changed_since", { revision: 0, layers: LAYERS, limit: 100 });
  call("graph_activity", { limit: 100 });
  call("graph_activity", { limit: 100, layers: LAYERS });
  for (const view of ["prd", "research", "plan", "handoff"]) call("render_view", { view });
  call("list_boards");
  call("read_human_board", { board_id: s.human });
  call("read_ai_board", { board_id: s.ai });
  call("render_board_snapshot", { board_id: s.human });
  call("list_journal_entries");
  call("graph_health");
  call("get_contribution_status", { contribution_id: "canary" });
  reads.push(tool(client, "graph_guide", {}));
  reads.push(tool(client, "list_projects", {}));
  reads.push(tool(client, "whoami", {}));
  return Promise.all(reads);
}

const leaks = (reads: Read[], canary: string) =>
  reads.filter((r) => r.text.includes(canary)).map((r) => r.label);

let a: Seeded; // public project that is read
let b: Seeded; // private, other project
let c: Seeded; // public, other project
let anon: Read[];
let member: Read[];
let anonClient: Client;
let memberClient: Client;
beforeAll(async () => {
  a = await seed("public", { code: CODE, docs: DOCS, note: NOTE, published: PUBLISHED });
  b = await seed("private", {
    code: OTHER + "b",
    docs: OTHER + "b",
    note: OTHER + "b",
    published: OTHER + "b",
  });
  c = await seed("public", {
    code: OTHER + "c",
    docs: OTHER + "c",
    note: OTHER + "c",
    published: OTHER + "c",
  });
  anonClient = await connect({});
  memberClient = await connect({ token: a.token });
  anon = await readEverything({}, a, anonClient);
  member = await readEverything({ token: a.token }, a, memberClient);
});
afterAll(async () => {
  await anonClient.close();
  await memberClient.close();
});

describe("canary: anonymous readers of a public project", () => {
  it("control: a member token sees every canary, so the seeded content is findable", () => {
    expect(leaks(member, CODE).length).toBeGreaterThan(5);
    expect(leaks(member, DOCS).length).toBeGreaterThan(0);
    expect(leaks(member, NOTE).length).toBeGreaterThan(0);
    expect(
      member.some((r) => r.label.startsWith("MCP query_graph") && r.text.includes(a.ids.symbol)),
    ).toBe(true);
  });

  it("control: no replayed read is a malformed request, so the anonymous results are not vacuous", () => {
    const expected = ["render_board_snapshot", "get_contribution_status", "whoami"];
    for (const r of member) {
      expect(r.text, r.label).not.toMatch(
        /INVALID_QUERY|invalid_type|Invalid input|too_big|too_small/,
      );
      if (r.label.startsWith("GET ")) expect(r.status, r.label).not.toBe(400);
      else if (r.isError)
        expect(
          expected.some((n) => r.label.startsWith("MCP " + n + " ")) ||
            r.text.includes("not_found"),
          r.label + " " + r.text.slice(0, 150),
        ).toBe(true);
    }
  });

  it("covers every read tool the MCP server registers", async () => {
    const names = (await anonClient.listTools()).tools.map((t) => t.name);
    const covered = new Set(
      anon.filter((r) => r.label.startsWith("MCP ")).map((r) => r.label.split(" ")[1]),
    );
    // Write tools are checked below; everything else must be replayed above.
    const writes = [
      "create_ai_board",
      "apply_ai_board_ops",
      "submit_contribution",
      "add_journal_entry",
      "update_journal_entry",
    ];
    expect(names.filter((n) => !covered.has(n) && !writes.includes(n))).toEqual([]);
  });

  it("never shows code-synced content (nodes, source excerpts, properties, titles)", () => {
    expect(leaks(anon, CODE)).toEqual([]);
    for (const id of [a.ids.file, a.ids.symbol, a.ids.unsourced, a.ids.superseded]) {
      // The id may appear in an error body that echoes the request path; node content must not.
      const reads = anon.filter((r) => r.label.includes(id));
      for (const r of reads) expect(r.text).not.toContain("canary project code");
    }
  });

  it("never shows docs-synced content", () => {
    expect(leaks(anon, DOCS)).toEqual([]);
  });

  it("denies direct reads of every repo-derived node and the pages that cite them", () => {
    for (const name of ["file", "symbol", "unsourced", "superseded", "docs", "pageHidden"]) {
      for (const r of anon.filter(
        (x) => x.label.startsWith("GET node") && x.label.endsWith(" " + name),
      )) {
        expect([403, 404], r.label).toContain(r.status);
      }
    }
    for (const r of anon.filter((x) => x.label === "GET document page hidden")) {
      expect(r.status).toBe(404);
    }
    const hidden = new Set([
      a.ids.file,
      a.ids.symbol,
      a.ids.unsourced,
      a.ids.superseded,
      a.ids.docs,
      a.ids.pageHidden,
    ]);
    for (const r of anon.filter((x) => x.label.startsWith("MCP get_graph_node"))) {
      const asked = [...hidden].some((id) => r.label.includes(id));
      if (asked) expect(r.isError, r.label).toBe(true);
    }
  });

  it("never shows an edge or id that touches a hidden node", () => {
    for (const id of [
      a.ids.file,
      a.ids.symbol,
      a.ids.unsourced,
      a.ids.superseded,
      a.ids.docs,
      a.ids.pageHidden,
    ]) {
      // Ids may only be echoed back in the request the client itself made (an error for that id).
      const found = anon.filter((r) => r.text.includes(id) && !r.label.includes(id));
      expect(
        found.map((r) => r.label),
        id,
      ).toEqual([]);
    }
  });

  it("anonymous write attempts are rejected and store nothing", async () => {
    const before = await w.owner.query(
      "SELECT count(*)::int AS n FROM graph_nodes WHERE project_id=$1",
      [a.project],
    );
    const res = await fetch(origin + "/v1/graph/projects/" + a.project + "/contributions", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({
        contributionId: "anon-" + tag,
        nodes: [{ type: "claim", title: "anon", provenance: url }],
      }),
    });
    expect(res.status).toBeGreaterThanOrEqual(400);
    const viaTool = await tool(anonClient, "submit_contribution", {
      project_id: a.project,
      contribution: {
        contributionId: "anon2-" + tag,
        nodes: [{ type: "claim", title: "anon", provenance: url }],
      },
    });
    expect(viaTool.isError).toBe(true);
    const after = await w.owner.query(
      "SELECT count(*)::int AS n FROM graph_nodes WHERE project_id=$1",
      [a.project],
    );
    expect(after.rows[0]).toEqual(before.rows[0]);
  });

  it("hides a document page that cites a hidden node, but not one citing a visible node", () => {
    const tree = anon.find((r) => r.label === "GET documents")!;
    expect(tree.text).not.toContain(a.ids.pageHidden);
    expect(tree.text).not.toContain("Prose about the spec");
    const pageVisible = anon.find((r) => r.label === "GET document page visible")!;
    expect(pageVisible.status).toBe(200);
  });

  // Publish gate (visibility.ts): a hand-written node shows only when marked public.
  it("shows a hand-written node marked public, but not the edges it holds into hidden nodes", () => {
    expect(leaks(anon, PUBLISHED).length).toBeGreaterThan(0);
    expect(anon.find((r) => r.label === "GET query?text=" + PUBLISHED)!.text).toContain(
      a.ids.published,
    );
    // The marked node links to the unmarked note: that edge is hidden with the note.
    expect(leaks(anon, a.ids.note)).toEqual([]);
    expect(leaks(anon, a.ids.handoff)).toEqual([]);
    expect(leaks(anon, a.ids.symbol)).toEqual([]);
    expect(leaks(anon, a.ids.docs)).toEqual([]);
  });

  it("hides hand-written notes quoting repo content from anonymous readers (not marked public)", () => {
    expect(leaks(anon, NOTE)).toEqual([]);
  });
});

describe("canary: a token for one project against another", () => {
  const denied = (r: Read) => (r.status === 0 ? r.isError : [401, 403, 404].includes(r.status));

  for (const [name, target, canary] of [
    ["private project B", () => b, () => OTHER + "b"],
    ["public project C", () => c, () => OTHER + "c"],
  ] as const) {
    if (name === "private project B")
      it("denies every read of " + name + " and leaks nothing", async () => {
        const t = target();
        const client = await connect({ token: a.token });
        try {
          const reads = await readEverything({ token: a.token }, t, client);
          // Project-agnostic reads (registry, guide, own listing) legitimately succeed.
          const scoped = reads.filter(
            (r) =>
              r.label.includes(t.project) ||
              r.label.includes(t.ids.note) ||
              r.label.includes("/projects/" + t.project),
          );
          expect(scoped.length).toBeGreaterThan(30);
          for (const r of scoped)
            expect(
              denied(r),
              r.label + " -> " + String(r.status) + " " + r.text.slice(0, 120),
            ).toBe(true);
          expect(leaks(reads, canary())).toEqual([]);
          for (const id of Object.values(t.ids))
            expect(reads.filter((r) => r.text.includes(id)).map((r) => r.label)).toEqual([]);
        } finally {
          await client.close();
        }
      });

    it("denies every write to " + name + " and stores nothing", async () => {
      const t = target();
      const count = () =>
        w.owner.query(
          "SELECT (SELECT count(*) FROM graph_nodes WHERE project_id=$1)::int AS n, (SELECT count(*) FROM graph_edges WHERE project_id=$1)::int AS e, (SELECT count(*) FROM graph_contributions WHERE project_id=$1)::int AS c",
          [t.project],
        );
      const before: unknown = (await count()).rows[0];
      const body = {
        contributionId: "cross-" + tag,
        nodes: [{ type: "claim", title: "cross " + tag, provenance: url }],
      };
      const res = await fetch(origin + "/v1/graph/projects/" + t.project + "/contributions", {
        method: "POST",
        headers: { "content-type": "application/json", authorization: "Bearer " + a.token },
        body: JSON.stringify(body),
      });
      expect([401, 403, 404]).toContain(res.status);
      const client = await connect({ token: a.token });
      try {
        const r = await tool(client, "submit_contribution", {
          project_id: t.project,
          contribution: body,
        });
        expect(r.isError).toBe(true);
        const board = await tool(client, "apply_ai_board_ops", {
          project_id: t.project,
          board_id: t.ai,
          ops: [],
        });
        expect(board.isError).toBe(true);
        const made = await tool(client, "create_ai_board", {
          project_id: t.project,
          title: "cross " + tag,
        });
        expect(made.isError).toBe(true);
      } finally {
        await client.close();
      }
      expect((await count()).rows[0]).toEqual(before);
    });
  }

  it("does not resolve one project's node ids under another project's path", async () => {
    for (const [from, to] of [
      [a, b],
      [a, c],
      [b, a],
    ] as const) {
      const r = await http(
        { token: from.token },
        "cross node",
        "/projects/" + from.project + "/nodes/" + to.ids.note,
      );
      expect(r.status).toBe(404);
      expect(r.text).not.toContain(OTHER);
    }
  });

  // #193: a token for another project reads a public project with exactly the anonymous rights.
  for (const [name, who, target, code] of [
    ["B's token on public A", () => b, () => a, CODE],
    ["A's token on public C", () => a, () => c, OTHER + "c"],
  ] as const) {
    it(name + " sees what an anonymous reader sees, and no code context", async () => {
      const t = target();
      const hiddenIds = [t.ids.file, t.ids.symbol, t.ids.unsourced, t.ids.superseded, t.ids.docs];
      const client = await connect({ token: who().token });
      const anonymous = await connect({});
      try {
        const reads = await readEverything({ token: who().token }, t, client);
        const baseline = await readEverything({}, t, anonymous);
        const scoped = (rs: Read[]) => rs.filter((r) => r.label.includes(t.project));
        expect(scoped(reads).length).toBeGreaterThan(30);
        expect(scoped(reads).map((r) => [r.label, r.status, r.isError])).toEqual(
          scoped(baseline).map((r) => [r.label, r.status, r.isError]),
        );
        expect(scoped(reads).some((r) => !r.isError && r.status !== 403 && r.status !== 404)).toBe(
          true,
        );
        // Same leaks as the anonymous reader (none for the code and docs canaries of A).
        expect(leaks(reads, code)).toEqual(leaks(baseline, code));
        if (t === a) expect(leaks(reads, code).concat(leaks(reads, DOCS))).toEqual([]);
        for (const id of hiddenIds)
          expect(
            reads.filter((r) => r.text.includes(id) && !r.label.includes(id)).map((r) => r.label),
          ).toEqual([]);
      } finally {
        await client.close();
        await anonymous.close();
      }
    });
  }
});

describe("canary: code-sync payloads", () => {
  const BODY = "canarybody" + tag;
  const INNER = "canaryinner" + tag;
  const TOP = "canarytop" + tag;
  const STRING = "canarystring" + tag;
  let root: string;
  beforeAll(() => {
    root = mkdtempSync(join(tmpdir(), "cboard-canary-"));
    const git = (args: string[]) => execFileSync("git", args, { cwd: root, stdio: "ignore" });
    git(["init"]);
    mkdirSync(join(root, "src"));
    writeFileSync(
      join(root, "src/leak.ts"),
      "// " +
        TOP +
        " top-level comment\n" +
        "const " +
        STRING +
        ' = "' +
        STRING +
        '";\n' +
        "export function leak() {\n  // " +
        INNER +
        ' inner comment\n  return "' +
        BODY +
        '";\n}\n',
    );
    git(["add", "."]);
    git([
      "-c",
      "user.name=Fixture",
      "-c",
      "user.email=fixture@example.invalid",
      "commit",
      "-m",
      "fixture",
    ]);
  });
  afterAll(() => {
    rmSync(root, { recursive: true, force: true });
  });

  it("carries names, paths, lines and edges, and keeps top-level comments and literals out", async () => {
    const snap = await extract(root);
    const text = JSON.stringify(snap.nodes) + JSON.stringify(snap.edges);
    expect(snap.nodes.some((n) => n.title.includes("#leak"))).toBe(true);
    expect(text).not.toContain(TOP);
    expect(text).not.toContain(STRING);
    // Source text lives only in symbol bodies (README: "bounded source excerpts"), never in identity fields.
    for (const n of snap.nodes) {
      const identity = JSON.stringify([
        n.clientKey,
        n.namespace,
        n.type,
        n.title,
        n.provenance,
        n.properties,
      ]);
      expect(identity, n.clientKey).not.toContain(BODY);
      expect(identity, n.clientKey).not.toContain(INNER);
    }
    expect(JSON.stringify(snap.edges)).not.toContain(BODY);
    for (const n of snap.nodes.filter((x) => x.body.includes(BODY))) expect(n.type).toBe("symbol");
    for (const n of snap.nodes) expect(n.provenance).not.toHaveLength(0);
  });

  it("everything stored by a real sync that holds source text is repo-derived (hidden from anonymous readers)", async () => {
    const f = await seed("public", {
      code: "x" + tag,
      docs: "y" + tag,
      note: "z" + tag,
      published: "w" + tag,
    });
    const api = new ContextApi(origin, f.project, f.token);
    const snap = await extract(root);
    await reconcile(api, snap, snap.namespace);
    const rows = await w.owner.query<{ id: string; repo: boolean }>(
      "SELECT n.id, EXISTS (SELECT 1 FROM graph_node_provenance p WHERE (p.project_id,p.id,p.revision)=(n.project_id,n.id,n.revision) AND p.locator->>'kind'='repo') AS repo FROM graph_nodes n WHERE n.project_id=$1 AND (n.body LIKE $2 OR n.title LIKE $2 OR n.properties::text LIKE $2)",
      [f.project, "%" + BODY + "%"],
    );
    expect(rows.rowCount).toBeGreaterThan(0);
    expect(rows.rows.every((r) => r.repo)).toBe(true);
    const anonRead = await http(
      {},
      "query",
      "/projects/" +
        f.project +
        "/query?text=" +
        BODY +
        "&layers=" +
        LAYERS.join(",") +
        "&include_inactive=true",
    );
    expect(anonRead.text).not.toContain(BODY);
    const edges = await http(
      {},
      "edges",
      "/projects/" + f.project + "/edges?include_inactive=true",
    );
    expect(edges.text).not.toContain(BODY);
  });

  // Owner decision 2026-11-22: bounded source excerpts stay in the sync payload (symbol bodies,
  // packages/code-context/README.md) and are members-only: repo-derived nodes are never shown to
  // readers without project context. Dropping them from the payload would be a product change, so
  // this stays an expected failure against #192 principle 1 ("sync structure, never source text").
  it.fails("GAP #192: the sync payload carries no source text at all", async () => {
    const snap = await extract(root);
    expect(JSON.stringify(snap)).not.toContain(BODY);
  });
});
