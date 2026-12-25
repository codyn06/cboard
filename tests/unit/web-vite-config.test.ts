import { createServer as createHttpServer } from "node:http";
import type { AddressInfo } from "node:net";
import { createServer, type UserConfig } from "vite";
import { afterEach, describe, expect, it, vi } from "vitest";
import config, { apiProxy } from "../../apps/web/vite.config.js";

const load = (command: "serve" | "build"): UserConfig => config({ command, mode: "test" });

describe("vite config", () => {
  afterEach(() => {
    vi.unstubAllEnvs();
  });

  it("refuses to serve without CBOARD_API_ORIGIN instead of guessing a server", () => {
    vi.stubEnv("CBOARD_API_ORIGIN", undefined);
    expect(() => load("serve")).toThrow(/CBOARD_API_ORIGIN/);
    expect(() => load("build")).not.toThrow();
  });

  it("proxies the API, MCP and board sockets to CBOARD_API_ORIGIN", () => {
    vi.stubEnv("CBOARD_API_ORIGIN", "http://127.0.0.1:4100");
    const proxy = load("serve").server?.proxy ?? {};
    expect(Object.keys(proxy)).toEqual(["/v1", "/mcp", "/ws"]);
    expect(proxy["/ws"]).toMatchObject({ target: "http://127.0.0.1:4100", ws: true });
  });

  it("sends the API's Origin for its own page only, so the server's allow-list still holds", async () => {
    const seen: (string | undefined)[] = [];
    const api = createHttpServer((req, res) => {
      seen.push(req.headers.origin);
      res.end("{}");
    });
    await new Promise<void>((done) => api.listen(0, "127.0.0.1", done));
    const target = `http://127.0.0.1:${String((api.address() as AddressInfo).port)}`;
    const web = await createServer({
      configFile: false,
      logLevel: "silent",
      server: { host: "127.0.0.1", port: 0, proxy: apiProxy(target), ws: false },
    });
    try {
      await web.listen();
      const address = web.httpServer?.address() as AddressInfo;
      const page = `http://127.0.0.1:${String(address.port)}`;
      for (const origin of [page, "http://evil.example"]) {
        await fetch(`${page}/v1/projects`, { method: "POST", headers: { origin } });
      }
      expect(seen).toEqual([target, "http://evil.example"]);
    } finally {
      await web.close();
      await new Promise((done) => api.close(done));
    }
  });
});
