/// <reference types="node" />
import { defineConfig } from "vite";

/**
 * Plain Vite, no plugins. `/v1` is proxied to the API so the browser sees one origin: the
 * SameSite=Strict session cookie and the API's same-origin checks then work unchanged.
 * CBOARD_WEB_PORT (default 5393) and CBOARD_API_ORIGIN (default http://127.0.0.1:5394).
 */
const port = Number(process.env["CBOARD_WEB_PORT"] ?? "5393");
const api = process.env["CBOARD_API_ORIGIN"] ?? "http://127.0.0.1:5394";

export default defineConfig({
  // Beside, not over, the declaration output tsc -b writes into dist.
  build: { outDir: "dist/site" },
  server: { port, strictPort: true, proxy: { "/v1": api, "/mcp": api } },
  preview: { port, strictPort: true, proxy: { "/v1": api, "/mcp": api } },
});
