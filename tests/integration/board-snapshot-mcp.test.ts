import { createHash, randomUUID } from "node:crypto";
import type { AddressInfo } from "node:net";
import type { Server } from "node:http";
import { afterAll, beforeAll, expect, it } from "vitest";
import { Client, StreamableHTTPClientTransport } from "@modelcontextprotocol/client";
import { issueAccessToken } from "../../packages/access/src/index.js";
import {
  createSnapshotRenderer,
  type SnapshotRenderer,
} from "../../packages/board-snapshot/src/index.js";
import { createBoardSync } from "../../packages/board-sync/src/index.js";
import { applyOps, writeFile } from "../../packages/board-sync/src/store.js";
import { createGraphHandler } from "../../packages/mcp/src/index.js";
import { createServer } from "../../apps/server/dist/index.js";
import { World } from "./harness.js";
import { seedProject } from "./board-helpers.js";

let w: World;
let renderer: SnapshotRenderer;
beforeAll(async () => {
  w = await World.create();
  renderer = createSnapshotRenderer({ timeoutMs: 20_000 });
});
afterAll(async () => {
  await renderer.close();
  await w.close();
});

// 1x1 transparent PNG.
const PNG = Buffer.from(
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII=",
  "base64",
);
const PNG_SHA = createHash("sha256").update(PNG).digest("hex");

const shape = (id: string, extra: Record<string, unknown> = {}) => ({
  id,
  version: 1,
  versionNonce: 1,
  index: null,
  isDeleted: false,
  type: "rectangle",
  x: 0,
  y: 0,
  width: 80,
  height: 40,
  ...extra,
});

async function setup(
  opts: { visibility?: "private" | "public"; scopes?: string[]; snapshots?: boolean } = {},
) {
  const f = await seedProject(w, opts.visibility ?? "private", { owner: "owner" });
  const owner = f.users.owner ?? "";
  const human = await applyOps(w.runtimePool, f.human, owner, "seed-human", [
    shape("h1"),
    shape("h2", { x: 120, type: "ellipse" }),
    shape("h3", {
      x: 0,
      y: 80,
      type: "text",
      text: "human note",
      originalText: "human note",
      fontSize: 20,
      fontFamily: 5,
      width: 120,
      height: 25,
    }),
    shape("img", { x: 240, type: "image", fileId: PNG_SHA, status: "saved", scale: [1, 1] }),
    shape("gone", { isDeleted: true }),
  ]);
  expect(human.kind).toBe("applied");
  expect((await writeFile(w.runtimePool, f.human, PNG_SHA, "image/png", PNG, owner)).kind).toBe(
    "stored",
  );
  const clientId = randomUUID();
  const grant = randomUUID();
  await w.owner.query("INSERT INTO agent_clients VALUES($1,$2,'snapshot test')", [clientId, owner]);
  await w.owner.query("INSERT INTO agent_grants VALUES($1,$2,$3,$4,$5,NULL)", [
    grant,
    clientId,
    f.projectId,
    owner,
    opts.scopes ?? ["board:read"],
  ]);
  const pat = await issueAccessToken(w.owner, grant, new Date(Date.now() + 3600000));
  const secret = "s".repeat(48);
  const boards = createBoardSync({ pool: w.runtimePool, sessionSecret: secret });
  const server: Server = createServer({
    db: w.db,
    sessionSecret: secret,
    boards,
    handler: createGraphHandler({
      pool: w.runtimePool,
      sessionSecret: secret,
      ...(opts.snapshots === false ? {} : { snapshots: renderer }),
    }),
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const url = new URL(`http://127.0.0.1:${String((server.address() as AddressInfo).port)}/mcp`);
  const agent = new Client({ name: "snapshot-agent", version: "1" });
  await agent.connect(
    new StreamableHTTPClientTransport(url, {
      requestInit: { headers: { authorization: `Bearer ${pat.token}` } },
    }),
  );
  const anonymous = new Client({ name: "snapshot-anon", version: "1" });
  await anonymous.connect(new StreamableHTTPClientTransport(url));
  return {
    f,
    agent,
    anonymous,
    async close() {
      await agent.close();
      await anonymous.close();
      await new Promise<void>((resolve, reject) => {
        server.close((e) => {
          if (e) reject(e);
          else resolve();
        });
      });
    },
  };
}

interface Snapshot {
  board: { id: string; surface: string };
  seq: number;
  format: string;
  element_count: number;
  svg: string;
}
function parse(result: Awaited<ReturnType<Client["callTool"]>>) {
  const text = result.content.find((c) => c.type === "text");
  if (text?.type !== "text") throw new Error("missing text content");
  return JSON.parse(text.text) as {
    untrusted?: boolean;
    data?: Snapshot;
    code?: string;
  };
}

it("renders the human board as SVG for a board:read agent, with images and the seq drawn", async () => {
  const s = await setup();
  try {
    const listed = await s.agent.listTools();
    const tool = listed.tools.find((t) => t.name === "render_board_snapshot");
    expect(tool?.annotations).toMatchObject({ readOnlyHint: true, destructiveHint: false });
    const result = await s.agent.callTool({
      name: "render_board_snapshot",
      arguments: { project_id: s.f.projectId, board_id: s.f.human },
    });
    expect(result.isError).not.toBe(true);
    const body = parse(result);
    expect(body.untrusted).toBe(true);
    expect(body.data).toMatchObject({
      board: { id: s.f.human, surface: "human" },
      format: "svg",
      element_count: 4,
    });
    expect(body.data?.seq).toBeGreaterThan(0);
    expect(body.data?.svg).toContain("human note");
    expect(body.data?.svg).toContain("data:image/png;base64,");
  } finally {
    await s.close();
  }
});

it("renders AI boards too and reads public boards anonymously", async () => {
  const s = await setup({ visibility: "public" });
  try {
    const ai = parse(
      await s.agent.callTool({
        name: "render_board_snapshot",
        arguments: { project_id: s.f.projectId, board_id: s.f.ai },
      }),
    );
    expect(ai.data).toMatchObject({ board: { surface: "ai" }, element_count: 0 });
    const anon = await s.anonymous.callTool({
      name: "render_board_snapshot",
      arguments: { project_id: s.f.projectId, board_id: s.f.human },
    });
    expect(anon.isError).not.toBe(true);
    expect(parse(anon).data?.element_count).toBe(4);
  } finally {
    await s.close();
  }
});

it("denies without board:read, on private projects anonymously, and on unknown boards", async () => {
  const s = await setup({ scopes: ["graph:read"] });
  try {
    const args = { project_id: s.f.projectId, board_id: s.f.human };
    for (const [client, board] of [
      [s.agent, s.f.human],
      [s.anonymous, s.f.human],
      [s.agent, randomUUID()],
    ] as const) {
      const r = await client.callTool({
        name: "render_board_snapshot",
        arguments: { ...args, board_id: board },
      });
      expect(r.isError).toBe(true);
      expect(JSON.stringify(r.content)).not.toContain("<svg");
    }
  } finally {
    await s.close();
  }
});

it("returns a typed SNAPSHOT_UNAVAILABLE error when no renderer is configured", async () => {
  const s = await setup({ snapshots: false });
  try {
    const r = await s.agent.callTool({
      name: "render_board_snapshot",
      arguments: { project_id: s.f.projectId, board_id: s.f.human },
    });
    expect(r.isError).toBe(true);
    expect(parse(r).code).toBe("SNAPSHOT_UNAVAILABLE");
  } finally {
    await s.close();
  }
});
