import { randomUUID } from "node:crypto";
import { afterAll, beforeAll, expect, it } from "vitest";
import { AccessService, issueAccessToken } from "../../packages/access/src/index.js";
import { AgentBoardService } from "../../packages/board-sync/src/agent.js";
import { World } from "./harness.js";
import { seedProject, startBoardServer, Client as BoardClient } from "./board-helpers.js";
import { applyOps } from "../../packages/board-sync/src/store.js";
import { Client, StreamableHTTPClientTransport } from "@modelcontextprotocol/client";
import { createGraphHandler } from "../../packages/mcp/src/index.js";
import { createServer } from "../../apps/server/dist/index.js";
import { createBoardSync } from "../../packages/board-sync/src/index.js";
import type { AddressInfo } from "node:net";

let w: World;
beforeAll(async () => {
  w = await World.create();
});

const create = {
  op: "create",
  base_version: 0,
  element: { type: "rectangle", x: 0, y: 0, width: 100, height: 50 },
};
it("rejects renderer-incompatible payloads before they can persist or broadcast", async () => {
  const { f, service, principal } = await fixture();
  for (const invalid of [
    { link: 123 },
    { boundElementIds: 123 },
    { type: "text", text: "label", font: 123 },
    { roundness: 123 },
    { startBinding: 123 },
    { strokeStyle: ["solid"] },
  ]) {
    await expect(
      service.applyAiBoardOps(principal, f.projectId, f.ai, [
        { ...create, element: { ...create.element, ...invalid } },
      ]),
    ).rejects.toMatchObject({ status: 400 });
  }
  expect((await service.readBoard(principal, f.projectId, f.ai, "ai")).elements).toHaveLength(0);
});

it("normalizes omitted freedraw pressure fields and validates explicit pressure samples", async () => {
  const { f, service, principal } = await fixture();
  const made = await service.applyAiBoardOps(principal, f.projectId, f.ai, [
    {
      ...create,
      element: {
        type: "freedraw",
        points: [
          [0, 0],
          [10, 10],
        ],
      },
    },
  ]);
  expect(made.accepted).toHaveLength(1);
  const scene = await service.readBoard(principal, f.projectId, f.ai, "ai");
  expect(scene.elements[0]).toMatchObject({ pressures: [], simulatePressure: true });
  const invalid = await service.applyAiBoardOps(principal, f.projectId, f.ai, [
    {
      ...create,
      element: {
        type: "freedraw",
        points: [
          [0, 0],
          [10, 10],
        ],
        simulatePressure: false,
      },
    },
  ]);
  expect(invalid.rejected[0]).toMatchObject({ reason: "INVALID_ELEMENT" });
  const valid = await service.applyAiBoardOps(principal, f.projectId, f.ai, [
    {
      ...create,
      element: {
        type: "freedraw",
        points: [
          [0, 0],
          [10, 10],
        ],
        simulatePressure: false,
        pressures: [0.3, 0.6],
      },
    },
  ]);
  expect(valid.accepted).toHaveLength(1);
});

it("bounds repeated stale current states and gives an explicit retrieval route", async () => {
  const { f, service, principal } = await fixture();
  const made = await service.applyAiBoardOps(principal, f.projectId, f.ai, [
    {
      ...create,
      element: { type: "text", text: "x".repeat(110000), width: 1000, height: 24 },
    },
  ]);
  const id = made.accepted[0]?.id;
  if (!id) throw new Error("missing large element");
  const result = await service.applyAiBoardOps(
    principal,
    f.projectId,
    f.ai,
    Array.from({ length: 200 }, () => ({
      op: "update",
      element_id: id,
      base_version: 2,
      element: { x: 12 },
    })),
  );
  expect(Buffer.byteLength(JSON.stringify(result))).toBeLessThan(1024 * 1024);
  expect(result.rejected).toHaveLength(200);
  expect(result.rejected[0]?.current).toMatchObject({ id, version: 1 });
  expect(result.rejected.find((r) => r.current === null)).toMatchObject({
    current_omitted: true,
    read_current: {
      tool: "read_ai_board",
      project_id: f.projectId,
      board_id: f.ai,
      element_id: id,
    },
  });
  const current = await service.readBoard(principal, f.projectId, f.ai, "ai", undefined, 100, id);
  expect(current.elements).toHaveLength(1);
  expect(current.elements[0]).toMatchObject({ id, version: 1, text: "x".repeat(110000) });
});

it("broadcasts committed agent changes to a real board subscriber", async () => {
  const { f, principal, access } = await fixture(undefined, "public");
  const server = await startBoardServer(w);
  const socket = BoardClient.connect(server.socketUrl(f.ai), { origin: server.origin });
  try {
    await socket.hello();
    const service = new AgentBoardService(w.runtimePool, access, (id) =>
      server.boards.notifyChanged(id),
    );
    const result = await service.applyAiBoardOps(principal, f.projectId, f.ai, [create]);
    const delta = await socket.next("delta");
    expect(delta.elements[0]?.id).toBe(result.accepted[0]?.id);
    expect(delta.meta[result.accepted[0]?.id ?? ""]?.authorKind).toBe("agent");
  } finally {
    await socket.close();
    await server.close();
  }
});
it("rejects stale edits with current data, then permits fresh D20 update and deletion after a human edit", async () => {
  const { f, service, principal } = await fixture();
  const made = await service.applyAiBoardOps(principal, f.projectId, f.ai, [create]);
  const id = made.accepted[0]?.id;
  if (!id) throw new Error("missing created element");
  const human = await applyOps(w.runtimePool, f.ai, f.users.owner ?? "", "human-edit", [
    { id, version: 2, versionNonce: 5, index: "a0", isDeleted: false, type: "rectangle", x: 99 },
  ]);
  expect(human.kind).toBe("applied");
  const stale = await service.applyAiBoardOps(principal, f.projectId, f.ai, [
    { op: "update", element_id: id, base_version: 1, element: { x: 42 } },
  ]);
  expect(stale.rejected[0]).toMatchObject({
    reason: "STALE_ELEMENT",
    current: { id, version: 2, x: 99, author_kind: "agent", last_editor_kind: "human" },
  });
  const fresh = await service.applyAiBoardOps(principal, f.projectId, f.ai, [
    { op: "update", element_id: id, base_version: 2, element: { x: 42 } },
  ]);
  expect(fresh.accepted[0]).toMatchObject({ id, version: 3 });
  const deleted = await service.applyAiBoardOps(principal, f.projectId, f.ai, [
    { op: "delete", element_id: id, base_version: 3 },
  ]);
  expect(deleted.accepted[0]).toMatchObject({ id, version: 4 });
  expect((await service.readBoard(principal, f.projectId, f.ai, "ai")).elements[0]).toMatchObject({
    id,
    isDeleted: true,
    version: 4,
  });
});

it("deletes agent-created elements after a human expands them above the agent payload cap", async () => {
  const { f, service, principal } = await fixture();
  const made = await service.applyAiBoardOps(principal, f.projectId, f.ai, [create]);
  const id = made.accepted[0]?.id;
  if (!id) throw new Error("missing agent element");
  const human = await applyOps(w.runtimePool, f.ai, f.users.owner ?? "", "large-human-edit", [
    {
      id,
      version: 2,
      versionNonce: 5,
      index: "a0",
      isDeleted: false,
      type: "text",
      x: 0,
      y: 0,
      width: 1000,
      height: 25,
      text: "x".repeat(251000),
      originalText: "",
      fontSize: 20,
      fontFamily: 2,
    },
  ]);
  expect(human.kind).toBe("applied");
  if (human.kind !== "applied") throw new Error("human write refused");
  expect(human.ack.accepted).toHaveLength(1);
  const deleted = await service.applyAiBoardOps(principal, f.projectId, f.ai, [
    {
      op: "delete",
      element_id: id,
      base_version: 2,
    },
  ]);
  expect(deleted.accepted).toEqual([{ op_index: 0, id, version: 3 }]);
  const read = await service.readBoard(principal, f.projectId, f.ai, "ai", undefined, 100, id);
  expect(read.elements[0]).toMatchObject({
    id,
    isDeleted: true,
    version: 3,
    text: "x".repeat(251000),
  });
});

it("denies human boards in the service and trigger and never changes human-created AI elements", async () => {
  const { f, service, principal, client } = await fixture();
  await expect(
    service.applyAiBoardOps(principal, f.projectId, f.human, [create]),
  ).rejects.toMatchObject({ status: 403 });
  await expect(
    w.runtimePool.query(
      `INSERT INTO whiteboard_elements(board_id,element_id,version,version_nonce,data,author_kind,author_id,last_editor_kind,last_editor_id) VALUES($1,'denied',1,1,'{}','agent',$2,'agent',$2)`,
      [f.human, client],
    ),
  ).rejects.toMatchObject({ code: "42501" });
  await applyOps(w.runtimePool, f.ai, f.users.owner ?? "", "human-create", [
    {
      id: "human",
      type: "text",
      text: "User content",
      version: 1,
      versionNonce: 1,
      index: "a0",
      isDeleted: false,
    },
  ]);
  for (const op of [
    { op: "update", element_id: "human", base_version: 1, element: { text: "overwrite" } },
    { op: "delete", element_id: "human", base_version: 1 },
  ]) {
    const result = await service.applyAiBoardOps(principal, f.projectId, f.ai, [op]);
    expect(result.rejected[0]).toMatchObject({
      reason: "HUMAN_AUTHORED_ELEMENT",
      current: { text: "User content", version: 1 },
    });
  }
});

it("denies cross-project, wrong surface, archived boards, and invalid sources", async () => {
  const { f, service, principal } = await fixture();
  const other = await seedProject(w, "private", { owner: "owner" });
  await expect(service.listBoards(principal, other.projectId)).rejects.toMatchObject({
    status: 404,
  });
  // A public project of someone else reads like an anonymous reader's, and never writes (#193).
  const shared = await seedProject(w, "public", { owner: "owner" });
  expect((await service.listBoards(principal, shared.projectId)).boards.length).toBeGreaterThan(0);
  await expect(service.createAiBoard(principal, shared.projectId, "nope")).rejects.toMatchObject({
    status: 403,
  });
  await expect(
    service.applyAiBoardOps(principal, shared.projectId, shared.ai, [create]),
  ).rejects.toMatchObject({ status: 403 });
  await expect(service.readBoard(principal, f.projectId, other.ai, "ai")).rejects.toMatchObject({
    status: 404,
  });
  await expect(service.readBoard(principal, f.projectId, f.human, "ai")).rejects.toMatchObject({
    code: "WRONG_SURFACE",
  });
  for (const source of [f.ai, other.human, randomUUID()])
    await expect(
      service.createAiBoard(principal, f.projectId, "invalid", [source]),
    ).rejects.toBeInstanceOf(Error);
  const empty = await service.createAiBoard(principal, f.projectId, "No sources");
  expect(empty.source_board_ids).toEqual([]);
  await w.owner.query("UPDATE whiteboards SET archived=true WHERE id=$1", [f.ai]);
  await expect(
    service.applyAiBoardOps(principal, f.projectId, f.ai, [create]),
  ).rejects.toMatchObject({ status: 404 });
  await expect(service.readBoard(principal, f.projectId, f.ai, "ai")).rejects.toMatchObject({
    status: 404,
  });
});

it("uses fresh explicit scopes, membership, token and grant state on every operation", async () => {
  const { f, service, principal, grant, pat } = await fixture(["graph:read", "graph:contribute"]);
  await expect(
    service.applyAiBoardOps(principal, f.projectId, f.ai, [create]),
  ).rejects.toMatchObject({ status: 404 });
  await w.owner.query(
    "UPDATE agent_grants SET scopes=ARRAY['board:read','board:write'] WHERE id=$1",
    [grant],
  );
  expect(
    (await service.applyAiBoardOps(principal, f.projectId, f.ai, [create])).accepted,
  ).toHaveLength(1);
  await w.owner.query("UPDATE project_members SET role='viewer' WHERE project_id=$1", [
    f.projectId,
  ]);
  await expect(
    service.applyAiBoardOps(principal, f.projectId, f.ai, [create]),
  ).rejects.toMatchObject({ status: 403 });
  await w.owner.query("UPDATE project_members SET role='owner' WHERE project_id=$1", [f.projectId]);
  await w.owner.query("UPDATE access_tokens SET revoked_at=now() WHERE id=$1", [pat.tokenId]);
  await expect(service.readBoard(principal, f.projectId, f.ai, "ai")).rejects.toMatchObject({
    status: 401,
  });
  await w.owner.query("UPDATE access_tokens SET revoked_at=NULL WHERE id=$1", [pat.tokenId]);
  await w.owner.query("UPDATE agent_grants SET revoked_at=now() WHERE id=$1", [grant]);
  await expect(
    service.applyAiBoardOps(principal, f.projectId, f.ai, [create]),
  ).rejects.toMatchObject({ status: 401 });
});

it("bounds batches, rejects metadata spoofing and paginates scenes without dropping elements", async () => {
  const { f, service, principal } = await fixture();
  for (const key of ["id", "index", "version", "author_kind", "last_editor_id"])
    await expect(
      service.applyAiBoardOps(principal, f.projectId, f.ai, [
        { ...create, element: { type: "rectangle", [key]: "spoof" } },
      ]),
    ).rejects.toMatchObject({ code: "SERVER_METADATA" });
  await expect(
    service.applyAiBoardOps(principal, f.projectId, f.ai, Array(201).fill(create)),
  ).rejects.toBeInstanceOf(Error);
  await expect(
    service.applyAiBoardOps(principal, f.projectId, f.ai, [
      { ...create, element: { type: "text", text: "a".repeat(1048576) } },
    ]),
  ).rejects.toMatchObject({ status: 413 });
  await service.applyAiBoardOps(principal, f.projectId, f.ai, [create, create, create]);
  const first = await service.readBoard(principal, f.projectId, f.ai, "ai", undefined, 2);
  expect(first.truncated).toBe(true);
  const second = await service.readBoard(
    principal,
    f.projectId,
    f.ai,
    "ai",
    first.next_cursor ?? undefined,
    2,
  );
  expect(second.truncated).toBe(false);
  expect(new Set([...first.elements, ...second.elements].map((e) => e.id)).size).toBe(3);
});

it("exposes board schemas through real PAT MCP and permits anonymous public reads only", async () => {
  const { f, pat } = await fixture(undefined, "public");
  const secret = "a".repeat(48);
  const boards = createBoardSync({ pool: w.runtimePool, sessionSecret: secret });
  const server = createServer({
    db: w.db,
    sessionSecret: secret,
    boards,
    handler: createGraphHandler({
      pool: w.runtimePool,
      sessionSecret: secret,
      notifyBoardChanged: (id) => boards.notifyChanged(id),
    }),
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const url = new URL(`http://127.0.0.1:${String((server.address() as AddressInfo).port)}/mcp`);
  const agent = new Client({ name: "board-agent-test", version: "1" });
  const anonymous = new Client({ name: "board-public-test", version: "1" });
  try {
    await agent.connect(
      new StreamableHTTPClientTransport(url, {
        requestInit: { headers: { authorization: `Bearer ${pat.token}` } },
      }),
    );
    await anonymous.connect(new StreamableHTTPClientTransport(url));
    const listed = await agent.listTools();
    expect(listed.tools.map((t) => t.name)).toEqual(
      expect.arrayContaining([
        "list_boards",
        "read_human_board",
        "read_ai_board",
        "create_ai_board",
        "apply_ai_board_ops",
      ]),
    );
    expect(
      (
        await agent.callTool({
          name: "apply_ai_board_ops",
          arguments: { project_id: f.projectId, board_id: f.ai, ops: [create] },
        })
      ).isError,
    ).not.toBe(true);
    const read = await anonymous.callTool({
      name: "read_ai_board",
      arguments: { project_id: f.projectId, board_id: f.ai },
    });
    expect(read.isError).not.toBe(true);
    const text = read.content.find((c) => c.type === "text");
    expect(text?.type).toBe("text");
    if (text?.type === "text") {
      expect(text.text).toContain('"untrusted":true');
      const elements = (JSON.parse(text.text) as { data: { elements: { id: string }[] } }).data
        .elements;
      const only = await agent.callTool({
        name: "read_ai_board",
        arguments: {
          project_id: f.projectId,
          board_id: f.ai,
          element_id: elements[0]?.id,
        },
      });
      expect(only.isError).not.toBe(true);
      const content = only.content.find((c) => c.type === "text");
      if (content?.type !== "text") throw new Error("missing element response");
      expect(
        (JSON.parse(content.text) as { data: { elements: unknown[] } }).data.elements,
      ).toHaveLength(1);
    }
    // A protected tool without a token is refused at the transport (HTTP 401, #193).
    await expect(
      anonymous.callTool({
        name: "apply_ai_board_ops",
        arguments: { project_id: f.projectId, board_id: f.ai, ops: [create] },
      }),
    ).rejects.toThrow(/invalid_token/);
    expect(
      (
        await agent.callTool({
          name: "apply_ai_board_ops",
          arguments: { project_id: f.projectId, board_id: f.human, ops: [create] },
        })
      ).isError,
    ).toBe(true);
  } finally {
    await agent.close();
    await anonymous.close();
    await new Promise<void>((resolve, reject) => {
      server.close((e) => {
        if (e) reject(e);
        else resolve();
      });
    });
  }
});
afterAll(async () => {
  await w.close();
});
async function fixture(
  scopes = ["board:read", "board:write"],
  visibility: "private" | "public" = "private",
) {
  const f = await seedProject(w, visibility, { owner: "owner" });
  const client = randomUUID(),
    grant = randomUUID();
  await w.owner.query("INSERT INTO agent_clients VALUES($1,$2,'board test')", [
    client,
    f.users.owner,
  ]);
  await w.owner.query("INSERT INTO agent_grants VALUES($1,$2,$3,$4,$5,NULL)", [
    grant,
    client,
    f.projectId,
    f.users.owner,
    scopes,
  ]);
  const pat = await issueAccessToken(w.owner, grant, new Date(Date.now() + 3600000));
  const access = new AccessService(w.runtimePool);
  const principal = await access.authenticate(`Bearer ${pat.token}`);
  const notified: string[] = [];
  const service = new AgentBoardService(w.runtimePool, access, (id) => {
    notified.push(id);
    return Promise.resolve();
  });
  return { f, client, grant, pat, access, principal, service, notified };
}
it("creates an AI board and reads editable raw shapes with bound text and server provenance", async () => {
  const { f, client, service, principal, notified } = await fixture();
  const b = await service.createAiBoard(principal, f.projectId, "Editable UI", [f.human]);
  const result = await service.applyAiBoardOps(principal, f.projectId, b.id, [
    {
      op: "create",
      base_version: 0,
      client_id: "box",
      element: {
        type: "rectangle",
        x: 0,
        y: 0,
        width: 200,
        height: 100,
        boundElements: [{ id: "label", type: "text" }],
      },
    },
    {
      op: "create",
      base_version: 0,
      client_id: "label",
      element: {
        type: "text",
        x: 10,
        y: 10,
        width: 100,
        height: 25,
        text: "Hello",
        containerId: "box",
      },
    },
  ]);
  expect(result.accepted).toHaveLength(2);
  const read = await service.readBoard(principal, f.projectId, b.id, "ai");
  expect(read.elements).toHaveLength(2);
  const box = read.elements.find((e) => e.type === "rectangle");
  const label = read.elements.find((e) => e.type === "text");
  expect(box).toMatchObject({
    version: 1,
    index: "a0",
    author_kind: "agent",
    author_id: client,
  });
  expect(label?.containerId).toBe(box?.id);
  expect(box?.boundElements).toEqual([{ id: label?.id, type: "text" }]);
  expect(notified).toEqual([b.id]);
});
