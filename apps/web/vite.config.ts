/// <reference types="node" />
import { createReadStream, cpSync, existsSync, readFileSync, statSync } from "node:fs";
import type { ClientRequest, IncomingMessage } from "node:http";
import { createRequire } from "node:module";
import { dirname, join, normalize, resolve, sep } from "node:path";
import { defineConfig, type Plugin, type ProxyOptions } from "vite";

/**
 * `/v1`, `/mcp` and `/ws` (board sockets) go to a running `cboard serve`, so the browser sees one
 * origin and the SameSite=Strict session cookie works. The server accepts writes only from its own
 * origin, so a request from this dev server's own page is sent on with the API's Origin. Any other
 * Origin is passed through unchanged and the server refuses it.
 */
export function apiProxy(target: string): Record<string, ProxyOptions> {
  const apiOrigin = new URL(target).origin;
  const asApiOrigin = (out: ClientRequest, req: IncomingMessage) => {
    const { origin, host } = req.headers;
    if (host !== undefined && (origin === `http://${host}` || origin === `https://${host}`)) {
      out.setHeader("origin", apiOrigin);
    }
  };
  const route: ProxyOptions = {
    target,
    configure(proxy) {
      proxy.on("proxyReq", asApiOrigin);
      proxy.on("proxyReqWs", asApiOrigin);
    },
  };
  return { "/v1": route, "/mcp": route, "/ws": { ...route, ws: true } };
}

/** No default: guessing a port could point development at the live desktop app on 3847. */
function requiredApiOrigin(): string {
  const api = process.env["CBOARD_API_ORIGIN"];
  if (!api) {
    throw new Error(
      "Set CBOARD_API_ORIGIN to a development `cboard serve`, for example http://127.0.0.1:4100 (see docs/development.md).",
    );
  }
  return api;
}

const port = Number(process.env["CBOARD_WEB_PORT"] ?? "5393");
/** Optional TLS certificate and key paths, for testing over HTTPS. */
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

export default defineConfig(({ command }) => {
  // `vite dev` and `vite preview` both run as "serve"; a build needs no API.
  const proxy = command === "serve" ? apiProxy(requiredApiOrigin()) : {};
  return {
    // Beside, not over, the declaration output tsc -b writes into dist.
    build: { outDir: "dist/site" },
    resolve: { dedupe: ["react", "react-dom"] },
    plugins: [excalidrawFonts()],
    server: { port, strictPort: true, proxy, ...(https ? { https } : {}) },
    preview: { port, strictPort: true, proxy },
  };
});
