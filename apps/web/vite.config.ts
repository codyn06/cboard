/// <reference types="node" />
import { createReadStream, cpSync, existsSync, readFileSync, statSync } from "node:fs";
import { createRequire } from "node:module";
import { dirname, join, normalize, resolve, sep } from "node:path";
import { defineConfig, type Plugin } from "vite";

/**
 * Plain Vite. `/v1` is proxied to the API so the browser sees one origin: the
 * SameSite=Strict session cookie and the API's same-origin checks then work unchanged. `/ws`
 * (board sockets) goes to the same API server. CBOARD_WEB_PORT (default 5393) and
 * CBOARD_API_ORIGIN (default http://127.0.0.1:5394).
 */
const port = Number(process.env["CBOARD_WEB_PORT"] ?? "5393");
const api = process.env["CBOARD_API_ORIGIN"] ?? "http://127.0.0.1:5394";
const proxy = { "/v1": api, "/mcp": api, "/ws": { target: api, ws: true } };
/** Optional TLS for tablet testing over the LAN (`npm run dev:lan` sets both paths). */
const certFile = process.env["CBOARD_WEB_TLS_CERT"];
const keyFile = process.env["CBOARD_WEB_TLS_KEY"];
const https =
  certFile && keyFile ? { cert: readFileSync(certFile), key: readFileSync(keyFile) } : undefined;

/**
 * Self-hosted Excalidraw fonts: served at /fonts/ in dev and copied to the build output, so
 * Excalidraw (window.EXCALIDRAW_ASSET_PATH = "/") never falls back to its CDN.
 */
export function excalidrawFonts(): Plugin {
  const require = createRequire(import.meta.url);
  // The package's exports hide package.json; its main entry is dist/prod/index.js.
  const fonts = join(dirname(require.resolve("@excalidraw/excalidraw")), "fonts");
  let outDir = "";
  return {
    name: "cboard-excalidraw-fonts",
    configResolved(config) {
      outDir = resolve(config.root, config.build.outDir);
    },
    configureServer(server) {
      server.middlewares.use("/fonts", (req, res, next) => {
        const path = decodeURIComponent((req.url ?? "/").split("?")[0] ?? "/");
        const file = normalize(join(fonts, path));
        if (!file.startsWith(fonts + sep) || !existsSync(file) || !statSync(file).isFile()) {
          next();
          return;
        }
        res.setHeader(
          "content-type",
          file.endsWith(".woff2") ? "font/woff2" : "application/octet-stream",
        );
        res.setHeader("cache-control", "public, max-age=31536000, immutable");
        createReadStream(file).pipe(res);
      });
    },
    writeBundle() {
      cpSync(fonts, join(outDir, "fonts"), { recursive: true });
    },
  };
}

export default defineConfig({
  // Beside, not over, the declaration output tsc -b writes into dist.
  build: { outDir: "dist/site" },
  resolve: { dedupe: ["react", "react-dom"] },
  plugins: [excalidrawFonts()],
  server: { port, strictPort: true, proxy, ...(https ? { https } : {}) },
  preview: { port, strictPort: true, proxy },
});
