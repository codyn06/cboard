import { CLOSE, LIMITS } from "@cboard/board-protocol";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import {
  Client,
  element,
  seedProject,
  sorted,
  startBoardServer,
  type BoardServer,
  type Fixture,
} from "./board-helpers.js";
import { World } from "./harness.js";

// T4 board sync against PostgreSQL through the composed server (apps/server).
let w: World;
let s: BoardServer;
const clients: Client[] = [];
function connect(boardId: string, user: string | null, options: { origin?: string } = {}) {
  const client = Client.connect(s.socketUrl(boardId), {
    ...(user ? { cookie: s.login(user).cookie } : {}),
    origin: options.origin ?? s.origin,
  });
  clients.push(client);
  return client;
}

beforeAll(async () => {
  w = await World.create();
  s = await startBoardServer(w, { helloTimeoutMs: 300, permissionPollMs: 100 });
});
afterAll(async () => {
  for (const c of clients) c.ws.terminate();
  await s.close();
  await w.close();
});

async function stored(boardId: string, elementId: string) {
  const { rows } = await w.owner.query<{
    version: number;
    version_nonce: number;
    last_editor_kind: string;
    author_kind: string;
    author_id: string;
  }>(
    "SELECT version, version_nonce, last_editor_kind, author_kind, author_id FROM whiteboard_elements WHERE board_id=$1 AND element_id=$2",
    [boardId, elementId],
  );
  return rows[0] ?? null;
}

describe("board sync: two editors, a viewer and a revoked user", () => {
  let f: Fixture;
  beforeAll(async () => {
    f = await seedProject(w, "private", {
      owner: "owner",
      alice: "editor",
      bob: "admin",
      viewer: "viewer",
      revoked: "editor",
      idle: "editor",
      demoted: "editor",
    });
  });

  it("serves a snapshot with the caller's mode and surface", async () => {
    const a = connect(f.human, f.users["alice"] ?? null);
    const snapshot = await a.hello();
    expect(snapshot).toMatchObject({ boardId: f.human, surface: "human", mode: "edit", seq: 0 });
    expect(snapshot.elements).toEqual([]);
    const v = connect(f.human, f.users["viewer"] ?? null);
    expect((await v.hello()).mode).toBe("read");
  });

  it("converges concurrent edits and acknowledges every batch once", async () => {
    const a = connect(f.human, f.users["alice"] ?? null);
    const b = connect(f.human, f.users["bob"] ?? null);
    await Promise.all([a.hello(), b.hello()]);
    // Same element, same version, different nonces; plus one element each.
    const opA = a.ops([element("shared", 1, 50), element("a-only", 1, 1)]);
    const opB = b.ops([element("shared", 1, 10), element("b-only", 1, 2)]);
    const [ackA, ackB] = await Promise.all([a.ack(opA), b.ack(opB)]);
    expect(ackA.accepted.length + ackA.rejected.length).toBe(2);
    expect(ackB.accepted.length + ackB.rejected.length).toBe(2);
    await Promise.all([a.barrier(), b.barrier()]);
    // Exactly one ack per batch.
    expect(a.messages.filter((m) => m.type === "ack")).toEqual([]);
    expect(b.messages.filter((m) => m.type === "ack")).toEqual([]);
    expect(sorted(a.state)).toEqual(sorted(b.state));
    expect(sorted(a.state).map((e) => e.id)).toEqual(["a-only", "b-only", "shared"]);
    const fresh = connect(f.human, f.users["owner"] ?? null);
    await fresh.hello();
    expect(sorted(fresh.state)).toEqual(sorted(a.state));
    // Server-assigned author metadata, never client data.
    const row = await stored(f.human, "a-only");
    expect(row).toMatchObject({
      author_kind: "human",
      last_editor_kind: "human",
      author_id: f.users["alice"],
    });
  });

  it("broadcasts accepted elements as a delta with server meta", async () => {
    const a = connect(f.human, f.users["alice"] ?? null);
    const b = connect(f.human, f.users["bob"] ?? null);
    await Promise.all([a.hello(), b.hello()]);
    const op = a.ops([element("delta-1", 1, 7, { x: 42 })]);
    const ack = await a.ack(op);
    const delta = await b.next("delta", (m) => m.elements.some((e) => e.id === "delta-1"));
    expect(delta.seq).toBe(ack.seq);
    expect(delta.elements[0]).toMatchObject({ id: "delta-1", x: 42, version: 1 });
    expect(delta.meta["delta-1"]).toEqual({
      authorKind: "human",
      lastEditorKind: "human",
      seq: ack.seq,
    });
  });

  it("rejects stale writes with the current element", async () => {
    const a = connect(f.human, f.users["alice"] ?? null);
    await a.hello();
    await a.ack(a.ops([element("stale-1", 3, 5)]));
    const ack = await a.ack(a.ops([element("stale-1", 2, 1)]));
    expect(ack.rejected.map((r) => [r.id, r.reason, r.current?.version])).toEqual([
      ["stale-1", "stale", 3],
    ]);
  });

  it("drops and logs viewer ops, rejecting each element read_only", async () => {
    const v = connect(f.human, f.users["viewer"] ?? null);
    await v.hello();
    const ack = await v.ack(v.ops([element("viewer-1", 1, 1), element("a-only", 9, 1)]));
    expect(ack.accepted).toEqual([]);
    expect(ack.rejected.map((r) => [r.id, r.reason])).toEqual([
      ["viewer-1", "read_only"],
      ["a-only", "read_only"],
    ]);
    expect(ack.rejected[0]?.current).toBeNull();
    expect(ack.rejected[1]?.current).toMatchObject({ id: "a-only", version: 1 });
    expect(await stored(f.human, "viewer-1")).toBeNull();
    expect((await stored(f.human, "a-only"))?.version).toBe(1);
    expect(s.logs.some((l) => l.event === "read_only_ops_dropped")).toBe(true);
  });

  it("disconnects a removed user within one message", async () => {
    const r = connect(f.human, f.users["revoked"] ?? null);
    await r.hello();
    await w.owner.query(
      "UPDATE project_members SET removed_at=now() WHERE project_id=$1 AND user_id=$2",
      [f.projectId, f.users["revoked"]],
    );
    r.ops([element("revoked-1", 1, 1)]);
    expect((await r.closed).code).toBe(CLOSE.forbidden);
    expect(await stored(f.human, "revoked-1")).toBeNull();
  });

  it("pushes revocation to idle sockets and downgrades changed roles", async () => {
    const idle = connect(f.human, f.users["idle"] ?? null);
    const demoted = connect(f.human, f.users["demoted"] ?? null);
    await Promise.all([idle.hello(), demoted.hello()]);
    await w.owner.query(
      "UPDATE project_members SET removed_at=now() WHERE project_id=$1 AND user_id=$2",
      [f.projectId, f.users["idle"]],
    );
    await w.owner.query(
      "UPDATE project_members SET role='viewer' WHERE project_id=$1 AND user_id=$2",
      [f.projectId, f.users["demoted"]],
    );
    expect((await idle.closed).code).toBe(CLOSE.forbidden);
    expect(await demoted.next("perm")).toEqual({ type: "perm", mode: "read" });
    const ack = await demoted.ack(demoted.ops([element("demoted-1", 1, 1)]));
    expect(ack.rejected[0]?.reason).toBe("read_only");
  });

  it("resyncs after an offline gap and accepts resent elements idempotently", async () => {
    const a = connect(f.human, f.users["alice"] ?? null);
    const b = connect(f.human, f.users["bob"] ?? null);
    await Promise.all([a.hello(), b.hello()]);
    await a.ack(a.ops([element("gap-before", 1, 1)]));
    const lastSeq = a.lastSeq;
    // A sends a batch and drops offline before reading its ack.
    a.ops([element("gap-unacked", 1, 3)]);
    for (let i = 0; i < 100 && (await stored(f.human, "gap-unacked")) === null; i++)
      await new Promise((resolve) => setTimeout(resolve, 20));
    a.ws.terminate();
    // While A is offline (the 30 s gap is simulated by events, not wall time), B edits.
    await b.ack(b.ops([element("gap-during", 1, 4), element("gap-before", 2, 9)]));
    const a2 = connect(f.human, f.users["alice"] ?? null);
    await a2.opened;
    a2.send({ type: "hello", protocol: 1, lastSeq });
    const snapshot = await a2.next("snapshot");
    const ids = snapshot.elements.map((e) => e.id).sort();
    expect(ids).toEqual(["gap-before", "gap-during", "gap-unacked"]);
    expect(snapshot.elements.find((e) => e.id === "gap-before")?.version).toBe(2);
    // The unacknowledged element is resent unchanged: a duplicate, acknowledged as accepted.
    const ack = await a2.ack(a2.ops([element("gap-unacked", 1, 3)]));
    expect(ack.accepted).toEqual([{ id: "gap-unacked", version: 1 }]);
    expect(ack.rejected).toEqual([]);
    const log = await w.owner.query(
      "SELECT count(*)::int AS n FROM whiteboard_element_log WHERE board_id=$1 AND element_id='gap-unacked'",
      [f.human],
    );
    expect(log.rows[0]).toEqual({ n: 1 });
  });

  it("relays presence without persisting it", async () => {
    const a = connect(f.human, f.users["alice"] ?? null);
    const b = connect(f.human, f.users["bob"] ?? null);
    await Promise.all([a.hello(), b.hello()]);
    a.send({ type: "presence", pointer: { x: 1, y: 2 }, selection: ["a-only"], tool: "selection" });
    const presence = await b.next("presence", (m) =>
      m.peers.some((p) => p.pointer?.x === 1 && p.userId === f.users["alice"]),
    );
    expect(presence.peers.find((p) => p.pointer?.x === 1)).toMatchObject({
      selection: ["a-only"],
      tool: "selection",
    });
  });
});

describe("board sync: exact-tie human vs agent", () => {
  it("lets a human tie beat an agent edit on an AI board and bumps the version", async () => {
    const f = await seedProject(w, "private", { owner: "owner" });
    const agentId = f.users["owner"];
    await w.owner.query(
      `INSERT INTO whiteboard_elements(board_id,element_id,version,version_nonce,index,is_deleted,data,author_kind,author_id)
       VALUES($1,'tie',3,100,'a0',false,$2,'agent',$3)`,
      [f.ai, JSON.stringify(element("tie", 3, 100)), agentId],
    );
    const c = connect(f.ai, f.users["owner"] ?? null);
    const snapshot = await c.hello();
    expect(snapshot.surface).toBe("ai");
    expect(snapshot.meta["tie"]).toMatchObject({ authorKind: "agent", lastEditorKind: "agent" });
    // Higher nonce: a same-kind tie would lose, but human beats agent on an exact tie.
    const ack = await c.ack(c.ops([element("tie", 3, 200, { x: 5 })]));
    expect(ack.rejected).toEqual([]);
    expect(ack.accepted.map((a) => [a.id, a.version])).toEqual([["tie", 4]]);
    expect(ack.accepted[0]?.element).toMatchObject({ id: "tie", version: 4, x: 5 });
    expect(await stored(f.ai, "tie")).toMatchObject({
      version: 4,
      version_nonce: 200,
      author_kind: "agent",
      last_editor_kind: "human",
    });
    // Human vs human tie with a higher nonce loses (Excalidraw rule).
    const lost = await c.ack(c.ops([element("tie", 4, 999)]));
    expect(lost.rejected[0]).toMatchObject({ id: "tie", reason: "stale" });
  });
});

describe("board sync: authentication, frames and anonymous access", () => {
  let f: Fixture;
  let pub: Fixture;
  beforeAll(async () => {
    f = await seedProject(w, "private", { owner: "owner", outsider: "viewer" });
    await w.owner.query("DELETE FROM project_members WHERE user_id=$1", [f.users["outsider"]]);
    pub = await seedProject(w, "public", { owner: "owner" });
  });

  it("closes malformed, binary and oversize frames with the right codes", async () => {
    const bad = connect(f.human, f.users["owner"] ?? null);
    await bad.hello();
    bad.sendRaw("{not json");
    expect((await bad.closed).code).toBe(CLOSE.badRequest);

    const binary = connect(f.human, f.users["owner"] ?? null);
    await binary.hello();
    binary.sendRaw(Buffer.from([1, 2, 3]), true);
    expect((await binary.closed).code).toBe(CLOSE.badRequest);

    const big = connect(f.human, f.users["owner"] ?? null);
    await big.hello();
    big.sendRaw(JSON.stringify({ type: "ping", pad: "x".repeat(LIMITS.maxMessageBytes) }));
    expect((await big.closed).code).toBe(CLOSE.tooLarge);

    const many = connect(f.human, f.users["owner"] ?? null);
    await many.hello();
    many.send({
      type: "ops",
      clientOpId: "too-many",
      elements: Array.from({ length: LIMITS.maxElementsPerOps + 1 }, (_, i) =>
        element(`m${String(i)}`, 1, 1),
      ),
    });
    expect((await many.closed).code).toBe(CLOSE.tooLarge);

    const early = connect(f.human, f.users["owner"] ?? null);
    await early.opened;
    early.send({ type: "ops", clientOpId: "x", elements: [element("early", 1, 1)] });
    expect((await early.closed).code).toBe(CLOSE.badRequest);
  });

  it("closes a socket that never says hello", async () => {
    const silent = connect(f.human, f.users["owner"] ?? null);
    expect((await silent.closed).code).toBe(CLOSE.helloTimeout);
  });

  it("refuses bad credentials, origins, agents and unknown boards", async () => {
    const forged = Client.connect(s.socketUrl(f.human), {
      cookie: "cboard_session=v1.forged.mac",
      origin: s.origin,
    });
    clients.push(forged);
    expect((await forged.closed).code).toBe(CLOSE.unauthenticated);
    expect((await connect(f.human, null).closed).code).toBe(CLOSE.unauthenticated);
    expect(
      (await connect(f.human, f.users["owner"] ?? null, { origin: "http://evil.test" }).closed)
        .code,
    ).toBe(CLOSE.forbidden);
    const agent = Client.connect(s.socketUrl(f.human), {
      origin: s.origin,
      headers: { authorization: `Bearer cbp_${"a".repeat(43)}` },
    });
    clients.push(agent);
    expect((await agent.closed).code).toBe(CLOSE.forbidden);
    expect((await connect(f.human, f.users["outsider"] ?? null).closed).code).toBe(
      CLOSE.boardNotFound,
    );
    expect(
      (await connect("00000000-0000-4000-8000-000000000000", f.users["owner"] ?? null).closed).code,
    ).toBe(CLOSE.boardNotFound);
  });

  it("serves anonymous readers of public projects and never lets them write", async () => {
    const anon = connect(pub.human, null);
    const snapshot = await anon.hello();
    expect(snapshot.mode).toBe("read");
    const ack = await anon.ack(anon.ops([element("anon-1", 1, 1)]));
    expect(ack.rejected).toEqual([{ id: "anon-1", reason: "read_only", current: null }]);
    expect(await stored(pub.human, "anon-1")).toBeNull();
  });

  it("answers ping with pong", async () => {
    const c = connect(f.human, f.users["owner"] ?? null);
    await c.hello();
    await c.barrier();
  });
});
