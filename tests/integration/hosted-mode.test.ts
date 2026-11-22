import { mkdtempSync, mkdirSync, rmSync, writeFileSync } from "node:fs";
import { request, type Server } from "node:http";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { randomBytes } from "node:crypto";
import { afterAll, beforeAll, describe, expect, it, vi } from "vitest";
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
  body = "{}",
): Promise<number> {
  return new Promise((resolve, reject) => {
    const req = request({ host: "127.0.0.1", port, path, method, headers }, (res) => {
      res.resume();
      res.on("end", () => {
        resolve(res.statusCode ?? 0);
      });
    });
    req.on("error", reject);
    req.end(method === "POST" ? body : undefined);
  });
}

function hostedServer(extra: Partial<Parameters<typeof createServer>[0]> = {}) {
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
    connectSources: [config.supabase?.url ?? ""],
    handler: createGraphHandler({ pool: w.db.pool, sessionSecret, ...config.mcp }),
    ...extra,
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
  it("hosted /mcp refuses a protected tool without a bearer token (401) but serves public reads", async () => {
    const port = await hostedServer();
    const headers = {
      host,
      "content-type": "application/json",
      accept: "application/json, text/event-stream",
    };
    const tool = (name: string) =>
      JSON.stringify({
        jsonrpc: "2.0",
        id: 1,
        method: "tools/call",
        params: { name, arguments: {} },
      });
    expect(await call(port, "/mcp", headers, "POST", tool("submit_contribution"))).toBe(401);
    expect(await call(port, "/mcp", headers, "POST", tool("graph_guide"))).toBe(200);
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

const HOSTED = {
  "strict-transport-security": "max-age=31536000",
  "x-content-type-options": "nosniff",
  "referrer-policy": "no-referrer",
};

describe("hosted security headers on every response (#35)", () => {
  it("covers API, MCP and static responses", async () => {
    const port = await hostedServer();
    const base = `http://127.0.0.1:${String(port)}`;
    const host = { host: "cboard.example.com" };
    const responses = {
      api: await fetch(base + "/v1/nope", { headers: host }),
      mcp: await fetch(base + "/mcp", { method: "POST", headers: host, body: "{}" }),
      health: await fetch(base + "/healthz"),
      asset: await fetch(base + "/index.html"),
      page: await fetch(base + "/boards/abc"),
    };
    for (const [name, res] of Object.entries(responses)) {
      for (const [header, value] of Object.entries(HOSTED)) {
        expect(res.headers.get(header), `${name} ${header}`).toBe(value);
      }
      expect(res.headers.get("x-frame-options"), name).toBe("DENY");
    }
    expect(responses.api.headers.get("content-security-policy")).toBe("frame-ancestors 'none'");
    expect(responses.mcp.headers.get("content-security-policy")).toBe("frame-ancestors 'none'");
    const csp = responses.page.headers.get("content-security-policy") ?? "";
    expect(csp).toContain("script-src 'self' 'wasm-unsafe-eval'");
    expect(csp).toContain("connect-src 'self' wss: https://ref.supabase.co");
    expect(csp).not.toContain("'unsafe-eval'");
  });
  it("adds no hosted headers in local mode", async () => {
    const port = await start({});
    const res = await fetch(`http://127.0.0.1:${String(port)}/v1/nope`);
    expect(res.headers.get("strict-transport-security")).toBeNull();
    expect(res.headers.get("content-security-policy")).toBeNull();
  });
});

describe("hosted rate limits (#35)", () => {
  const minute = 60_000;
  const limits = {
    auth: { ip: { limit: 2, windowMs: minute } },
    mcp: { ip: { limit: 100, windowMs: minute }, principal: { limit: 2, windowMs: minute } },
    contributions: undefined,
    upload: undefined,
  };
  const post = (base: string, path: string, headers: Record<string, string> = {}) =>
    fetch(base + path, {
      method: "POST",
      headers: { host: "cboard.example.com", "content-type": "application/json", ...headers },
      body: "{}",
    });

  it("answers 429 with retry-after and hosted headers once the window is full", async () => {
    const port = await hostedServer({ rateLimits: limits });
    const base = `http://127.0.0.1:${String(port)}`;
    expect((await post(base, "/v1/auth/session")).status).not.toBe(429);
    expect((await post(base, "/v1/auth/session")).status).not.toBe(429);
    const limited = await post(base, "/v1/auth/session");
    expect(limited.status).toBe(429);
    expect(Number(limited.headers.get("retry-after"))).toBeGreaterThan(0);
    expect(limited.headers.get("strict-transport-security")).toBe(
      HOSTED["strict-transport-security"],
    );
    expect(await limited.json()).toEqual({ error: "RATE_LIMITED" });
    // Other routes are untouched.
    expect((await fetch(base + "/healthz")).status).toBe(200);
  });
  it("hop-count mode limits per client address and ignores client-prepended entries", async () => {
    const port = await hostedServer({ rateLimits: limits, trustProxy: 1 });
    const base = `http://127.0.0.1:${String(port)}`;
    const from = (ip: string, spoof = "6.6.6.6") => ({ "x-forwarded-for": `${spoof}, ${ip}` });
    for (let i = 0; i < 2; i++) {
      await post(base, "/v1/auth/session", from("1.1.1.1", `9.9.9.${String(i)}`));
    }
    expect((await post(base, "/v1/auth/session", from("1.1.1.1", "7.7.7.7"))).status).toBe(429);
    expect((await post(base, "/v1/auth/session", from("2.2.2.2"))).status).not.toBe(429);
  });
  it("cloudflare mode keys on CF-Connecting-IP; other modes ignore it", async () => {
    const trusted = `http://127.0.0.1:${String(await hostedServer({ rateLimits: limits, trustProxy: "cloudflare" }))}`;
    const cf = (ip: string) => ({ "cf-connecting-ip": ip, "x-forwarded-for": "6.6.6.6" });
    await post(trusted, "/v1/auth/session", cf("1.1.1.1"));
    await post(trusted, "/v1/auth/session", cf("1.1.1.1"));
    expect((await post(trusted, "/v1/auth/session", cf("1.1.1.1"))).status).toBe(429);
    expect((await post(trusted, "/v1/auth/session", cf("2.2.2.2"))).status).not.toBe(429);
    // Untrusted: a rotating header buys nothing, every request is the same socket address.
    const plain = `http://127.0.0.1:${String(await hostedServer({ rateLimits: limits }))}`;
    await post(plain, "/v1/auth/session", cf("3.3.3.3"));
    await post(plain, "/v1/auth/session", cf("4.4.4.4"));
    expect((await post(plain, "/v1/auth/session", cf("5.5.5.5"))).status).toBe(429);
  });
  it("logs only the proxy shape, once", async () => {
    const warn = vi.spyOn(console, "warn").mockImplementation(() => undefined);
    try {
      const port = await hostedServer({ rateLimits: limits, trustProxy: "cloudflare" });
      const base = `http://127.0.0.1:${String(port)}`;
      await fetch(base + "/healthz", {
        headers: { "cf-connecting-ip": "81.97.145.24", "x-forwarded-for": "81.97.145.24, 9.9.9.9" },
      });
      await fetch(base + "/healthz");
      const lines = warn.mock.calls.map((call) => String(call[0]));
      expect(lines).toHaveLength(1);
      expect(JSON.parse(lines[0] ?? "{}")).toMatchObject({
        event: "proxy_shape",
        xffEntries: 2,
        cfConnectingIp: true,
        trueClientIp: false,
        socketPrivate: true,
      });
      expect(lines[0]).not.toContain("81.97.145.24");
    } finally {
      warn.mockRestore();
    }
  });
  it("applies a global ceiling to sign-in across addresses", async () => {
    const port = await hostedServer({
      rateLimits: { ...limits, auth: { global: { limit: 3, windowMs: minute } } },
      trustProxy: "cloudflare",
    });
    const base = `http://127.0.0.1:${String(port)}`;
    const from = (ip: string) => ({ "cf-connecting-ip": ip });
    for (const ip of ["1.1.1.1", "2.2.2.2", "3.3.3.3"]) {
      expect((await post(base, "/v1/auth/session", from(ip))).status).not.toBe(429);
    }
    const limited = await post(base, "/v1/auth/session", from("4.4.4.4"));
    expect(limited.status).toBe(429);
    expect(Number(limited.headers.get("retry-after"))).toBeGreaterThan(0);
  });
  it("matches the route the handlers match: backslashes and absolute-form targets", async () => {
    const port = await hostedServer({ rateLimits: limits });
    const host = { host: "cboard.example.com", "content-type": "application/json" };
    await call(port, "/v1/auth/session", host);
    await call(port, "/v1/auth/session", host);
    // new URL() reads "\\" as "/" and an absolute-form target by its path, as the handlers do.
    expect(await call(port, "/v1\\auth\\session", host)).toBe(429);
    expect(await call(port, "http://cboard.example.com/v1/auth/session", host)).toBe(429);
    expect(await call(port, "/v1/auth/session?x=1", host)).toBe(429);
  });
  it("limits per presented credential on /mcp", async () => {
    const port = await hostedServer({ rateLimits: limits });
    const base = `http://127.0.0.1:${String(port)}`;
    const as = (token: string) => ({ authorization: `Bearer ${token}` });
    await post(base, "/mcp", as("token-a"));
    await post(base, "/mcp", as("token-a"));
    expect((await post(base, "/mcp", as("token-a"))).status).toBe(429);
    expect((await post(base, "/mcp", as("token-b"))).status).not.toBe(429);
  });
  it("is off unless configured (local mode)", async () => {
    const port = await start({});
    const base = `http://127.0.0.1:${String(port)}`;
    for (let i = 0; i < 5; i++) {
      const res = await post(base, "/v1/auth/session", { host: `127.0.0.1:${String(port)}` });
      expect(res.status).not.toBe(429);
    }
  });
});
