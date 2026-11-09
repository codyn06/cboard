import { mkdirSync, mkdtempSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { createServer, request, type Server } from "node:http";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { createStaticHandler } from "@cboard/server";

let dir: string;
let secretDir: string;
let server: Server;
let base: string;
let hardened: Server;
let hardenedBase: string;

beforeAll(async () => {
  dir = mkdtempSync(join(tmpdir(), "cboard-static-"));
  secretDir = mkdtempSync(join(tmpdir(), "cboard-secret-"));
  const site = join(dir, "site");
  mkdirSync(join(site, "assets"), { recursive: true });
  mkdirSync(join(site, "fonts"));
  writeFileSync(join(site, "index.html"), "<!doctype html><title>app</title>");
  writeFileSync(join(site, "assets", "App-CSP0L5r3.js"), "console.log(1)");
  writeFileSync(join(site, "fonts", "x.woff2"), "font");
  writeFileSync(join(site, ".env"), "dotfile-secret");
  mkdirSync(join(site, ".git"));
  writeFileSync(join(site, ".git", "config"), "dotfile-secret");
  writeFileSync(join(dir, "outside.txt"), "outside");
  writeFileSync(join(secretDir, "secret.txt"), "secret");
  try {
    symlinkSync(secretDir, join(site, "link"), "junction");
  } catch {
    // Symlinks may need privileges; the traversal assertions below still run.
  }
  const handler = createStaticHandler(site);
  server = createServer((req, res) => {
    void handler(req, res).then((handled) => {
      if (!handled) res.writeHead(418).end("api");
    });
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  base = `http://127.0.0.1:${String((server.address() as AddressInfo).port)}`;
  const strict = createStaticHandler(site, { securityHeaders: true });
  hardened = createServer((req, res) => {
    void strict(req, res).then((handled) => {
      if (!handled) res.writeHead(418).end("api");
    });
  });
  await new Promise<void>((resolve) => hardened.listen(0, "127.0.0.1", resolve));
  hardenedBase = `http://127.0.0.1:${String((hardened.address() as AddressInfo).port)}`;
});
afterAll(async () => {
  await new Promise((resolve) => server.close(resolve));
  await new Promise((resolve) => hardened.close(resolve));
  rmSync(dir, { recursive: true, force: true });
  rmSync(secretDir, { recursive: true, force: true });
});

/** fetch() normalises dot segments, so raw paths go through node:http. */
function raw(path: string, method = "GET"): Promise<{ status: number; body: string }> {
  return new Promise((resolve, reject) => {
    const url = new URL(base);
    const req = request({ host: url.hostname, port: url.port, path, method }, (res) => {
      let body = "";
      res.on("data", (chunk: Buffer) => (body += chunk.toString()));
      res.on("end", () => {
        resolve({ status: res.statusCode ?? 0, body });
      });
    });
    req.on("error", reject);
    req.end();
  });
}

describe("static web app", () => {
  it("serves index.html at / with no-cache", async () => {
    const res = await fetch(base + "/");
    expect(res.status).toBe(200);
    expect(res.headers.get("content-type")).toBe("text/html; charset=utf-8");
    expect(res.headers.get("cache-control")).toBe("no-cache");
    expect(await res.text()).toContain("<title>app</title>");
  });
  it("falls back to index.html for SPA routes, GET and HEAD", async () => {
    const get = await fetch(base + "/boards/123?x=1");
    expect(get.status).toBe(200);
    expect(await get.text()).toContain("<title>app</title>");
    const head = await fetch(base + "/boards/123", { method: "HEAD" });
    expect(head.status).toBe(200);
    expect(await head.text()).toBe("");
  });
  it("serves hashed assets as immutable with the right type, other files briefly", async () => {
    const js = await fetch(base + "/assets/App-CSP0L5r3.js");
    expect(js.headers.get("content-type")).toBe("text/javascript; charset=utf-8");
    expect(js.headers.get("cache-control")).toContain("immutable");
    const font = await fetch(base + "/fonts/x.woff2");
    expect(font.headers.get("content-type")).toBe("font/woff2");
    expect(font.headers.get("cache-control")).not.toContain("immutable");
  });
  it("answers a missing asset with 404, not index.html", async () => {
    expect((await fetch(base + "/assets/missing.js")).status).toBe(404);
  });
  it("lists no directories", async () => {
    const res = await fetch(base + "/assets/");
    expect(await res.text()).toContain("<title>app</title>");
    expect((await fetch(base + "/assets")).headers.get("content-type")).toContain("text/html");
  });
  it("does not shadow API paths or answer other methods", async () => {
    for (const path of ["/v1/anything", "/ws/boards/x", "/mcp", "/healthz", "/v1"]) {
      expect((await fetch(base + path)).status).toBe(418);
    }
    expect((await fetch(base + "/", { method: "POST" })).status).toBe(418);
  });
  it("blocks path traversal, encoded or not, and symlink escapes", async () => {
    for (const path of [
      "/../outside.txt",
      "/%2e%2e/outside.txt",
      "/assets/../../outside.txt",
      "/..%2foutside.txt",
      "/%5c..%5coutside.txt",
      "/a%00b",
      "/%zz",
    ]) {
      const res = await raw(path);
      expect(res.body).not.toContain("outside");
      expect([200, 400, 404]).toContain(res.status);
    }
    const link = await raw("/link/secret.txt");
    expect(link.body).not.toContain("secret");
  });
  it("matches reserved prefixes after decoding and case-insensitively", async () => {
    for (const path of ["/V1/x", "/%76%31/x", "/MCP", "/Healthz", "/WS/boards/x"]) {
      const res = await raw(path);
      expect(res.body).toBe("api");
    }
    expect((await raw("/%76%31/x")).status).toBe(418);
  });
  it("never serves dotfiles or dot-directories", async () => {
    for (const path of ["/.env", "/.git/config", "/%2eenv", "/assets/.hidden", "/.well-known/x"]) {
      const res = await raw(path);
      expect(res.status).toBe(404);
      expect(res.body).not.toContain("dotfile-secret");
    }
  });
  it("adds browser hardening headers only when asked", async () => {
    const plain = await fetch(base + "/");
    expect(plain.headers.get("strict-transport-security")).toBeNull();
    expect(plain.headers.get("x-content-type-options")).toBe("nosniff");
    for (const path of ["/", "/boards/1", "/assets/App-CSP0L5r3.js"]) {
      const res = await fetch(hardenedBase + path);
      expect(res.headers.get("x-content-type-options")).toBe("nosniff");
      expect(res.headers.get("referrer-policy")).toBe("no-referrer");
      expect(res.headers.get("x-frame-options")).toBe("DENY");
      const csp = res.headers.get("content-security-policy") ?? "";
      if (path.startsWith("/assets/")) expect(csp).toBe("frame-ancestors 'none'");
      else {
        expect(csp).toContain("default-src 'self'");
        expect(csp).toContain("frame-ancestors 'none'");
        expect(csp).not.toContain("'unsafe-eval'");
      }
      expect(res.headers.get("strict-transport-security")).toBe(
        "max-age=31536000; includeSubDomains",
      );
    }
  });
});
