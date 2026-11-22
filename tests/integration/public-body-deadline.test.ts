// #193 hardening: a tokenless POST /mcp must deliver its body within the deadline, else 408.
import { randomBytes } from "node:crypto";
import { connect, type AddressInfo } from "node:net";
import type { Server } from "node:http";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { createGraphHandler } from "@cboard/mcp";
import { createServer } from "../../apps/server/dist/index.js";
import { World } from "./harness.js";

let w: World;
let server: Server;
let port: number;

beforeAll(async () => {
  w = await World.create();
  const secret = randomBytes(48);
  server = createServer({
    db: w.db,
    sessionSecret: secret,
    handler: createGraphHandler({
      pool: w.runtimePool,
      sessionSecret: secret,
      anonymousBodyTimeoutMs: 200,
    }),
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  port = (server.address() as AddressInfo).port;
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

/** Sends headers promising a body, then the given bytes, and returns what the server answers. */
function raw(sent: string, hold: boolean): Promise<string> {
  return new Promise((resolve, reject) => {
    const socket = connect(port, "127.0.0.1");
    let answer = "";
    socket.on("data", (d) => (answer += d.toString()));
    socket.on("close", () => {
      resolve(answer);
    });
    socket.on("error", reject);
    socket.write(
      "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\ncontent-type: application/json\r\n" +
        "accept: application/json, text/event-stream\r\ncontent-length: 1000\r\n\r\n" +
        sent,
    );
    if (!hold) socket.end();
    setTimeout(() => socket.destroy(), 3000);
  });
}

describe("tokenless MCP body deadline", () => {
  it("answers 408 REQUEST_TIMEOUT when the body stalls", async () => {
    const answer = await raw('{"jsonrpc":"2.0"', true);
    expect(answer).toMatch(/^HTTP\/1\.1 408/);
    expect(answer).toContain("REQUEST_TIMEOUT");
  });
});
