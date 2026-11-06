import { mkdtempSync, mkdirSync, rmSync, writeFileSync } from "node:fs";
import { request, type Server } from "node:http";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { randomBytes } from "node:crypto";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { createGraphHandler } from "@cboard/mcp";
import { createServer, parseConfig } from "../../apps/server/dist/index.js";
import { World } from "./harness.js";

let w: World;
let web: string;
const servers: Server[] = [];
const publicOrigin = "https://cboard.example.com";

async function start(options: Partial<Parameters<typeof createServer>[0]> = {}) {
  const sessionSecret = randomBytes(48);
  const server = createServer({ db: w.db, sessionSecret, ...options });
  servers.push(server);
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  return (server.address() as AddressInfo).port;
}

/** Raw request, so the Host header can be chosen (fetch forbids it). */
function call(
  port: number,
  path: string,
  headers: Record<string, string>,
  method = "POST",
): Promise<number> {
  return new Promise((resolve, reject) => {
    const req = request({ host: "127.0.0.1", port, path, method, headers }, (res) => {
      res.resume();
      res.on("end", () => {
        resolve(res.statusCode ?? 0);
      });
    });
    req.on("error", reject);
    req.end(method === "POST" ? "{}" : undefined);
  });
}

function hostedServer() {
  const config = parseConfig({
    CBOARD_HOSTED: "1",
    CBOARD_PG_RUNTIME_URL:
      "postgres://u:p@db.example.com/app?sslmode=verify-full&sslrootcert=/ca.pem",
    CBOARD_API_SESSION_SECRET: "x".repeat(40),
    CBOARD_WEB_ORIGIN: publicOrigin,
    CBOARD_WEB_EXTRA_ORIGINS: "https://alt.example.com",
    CBOARD_SUPABASE_URL: "https://ref.supabase.co",
    CBOARD_SUPABASE_PUBLISHABLE_KEY: "sb_publishable_x",
    CBOARD_SUPABASE_SECRET_KEY: "sb_secret_x",
  });
  const sessionSecret = randomBytes(48);
  return start({
    sessionSecret,
    allowedOrigins: config.allowedOrigins,
    secureCookies: config.secureCookies,
    webDist: web,
    webSecurityHeaders: true,
    handler: createGraphHandler({ pool: w.db.pool, sessionSecret, ...config.mcp }),
  });
}

beforeAll(async () => {
  w = await World.create();
  web = mkdtempSync(join(tmpdir(), "cboard-web-"));
  mkdirSync(join(web, "assets"));
  writeFileSync(join(web, "index.html"), "<!doctype html><title>cboard</title>");
});
afterAll(async () => {
  for (const server of servers) {
    server.closeAllConnections();
    await new Promise<void>((resolve, reject) =>
      server.close((error) => {
        if (error) reject(error);
        else resolve();
      }),
    );
  }
  rmSync(web, { recursive: true, force: true });
  await w.close();
});

describe("hosted MCP host and origin allow-list", () => {
  const host = "cboard.example.com";
  it.each(["/mcp", "/v1/graph/projects"])(
    "%s: allowed host and origin pass the guard",
    async (path) => {
      const port = await hostedServer();
      // Anything but 403 is past the guard (the status then depends on Accept and the token).
      expect(await call(port, path, { host, origin: publicOrigin })).not.toBe(403);
      expect(await call(port, path, { host, origin: "https://alt.example.com" })).not.toBe(403);
      expect(await call(port, path, { host: host + ":443", origin: publicOrigin })).not.toBe(403);
    },
  );
  it("hosted /mcp refuses a request without a bearer token (401)", async () => {
    const port = await hostedServer();
    const status = await call(port, "/mcp", {
      host,
      "content-type": "application/json",
      accept: "application/json, text/event-stream",
    });
    expect(status).toBe(401);
  });
  it("a request with no Origin header passes (non-browser MCP clients send none)", async () => {
    const port = await hostedServer();
    expect(await call(port, "/mcp", { host })).not.toBe(403);
  });
  it("rejects a foreign Origin with 403", async () => {
    const port = await hostedServer();
    expect(await call(port, "/mcp", { host, origin: "https://evil.example" })).toBe(403);
    expect(await call(port, "/mcp", { host, origin: "http://127.0.0.1:5393" })).toBe(403);
  });
  it("rejects a wrong or loopback Host with 403", async () => {
    const port = await hostedServer();
    expect(await call(port, "/mcp", { host: "evil.example", origin: publicOrigin })).toBe(403);
    expect(await call(port, "/mcp", { host: `127.0.0.1:${String(port)}` })).toBe(403);
    expect(await call(port, "/v1/graph/projects", { host: "alt.example.com" })).toBe(403);
  });
});

describe("local MCP validation is unchanged", () => {
  it("accepts loopback hosts and origins, refuses foreign ones", async () => {
    const sessionSecret = randomBytes(48);
    const port = await start({
      sessionSecret,
      handler: createGraphHandler({ pool: w.db.pool, sessionSecret }),
    });
    const host = `127.0.0.1:${String(port)}`;
    expect(await call(port, "/mcp", { host })).not.toBe(403);
    expect(await call(port, "/mcp", { host, origin: "http://localhost:5393" })).not.toBe(403);
    expect(await call(port, "/mcp", { host, origin: "https://cboard.example.com" })).toBe(403);
    expect(await call(port, "/mcp", { host: "cboard.example.com" })).toBe(403);
  });
});

describe("hosted server composition", () => {
  it("serves the web app, keeps healthz without detail, and 404s the dev session", async () => {
    const port = await hostedServer();
    const base = `http://127.0.0.1:${String(port)}`;
    const page = await fetch(base + "/boards/abc");
    expect(page.status).toBe(200);
    expect(page.headers.get("strict-transport-security")).toBe("max-age=31536000");
    expect(page.headers.get("x-frame-options")).toBe("DENY");
    expect(await page.text()).toContain("<title>cboard</title>");
    const health = await fetch(base + "/healthz");
    expect(await health.json()).toEqual({ ok: true });
    const dev = await fetch(base + "/v1/dev/session", {
      method: "POST",
      headers: { origin: publicOrigin, "content-type": "application/json" },
      body: JSON.stringify({ principal_id: w.human.id }),
    });
    expect(dev.status).toBe(404);
  });
  it("does not let the web fallback answer API paths", async () => {
    const port = await hostedServer();
    const base = `http://127.0.0.1:${String(port)}`;
    for (const path of ["/v1/nope", "/ws/nope", "/mcp"]) {
      const res = await fetch(base + path, { headers: { host: "cboard.example.com" } });
      expect(res.headers.get("content-type") ?? "").not.toContain("text/html");
    }
  });
});
