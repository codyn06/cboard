import { createReadStream, existsSync, statSync } from "node:fs";
import type { Server } from "node:http";
import { dirname, extname, isAbsolute, join, relative, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { createServer as createViteServer } from "vite";
import type { RawHandler } from "./app";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");

const TYPES: Record<string, string> = {
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".json": "application/json",
  ".svg": "image/svg+xml",
  ".png": "image/png",
  ".woff2": "font/woff2",
  ".woff": "font/woff",
  ".ttf": "font/ttf",
};

/**
 * Client hosting for the single-port server. Dev: Vite in middleware mode (HMR socket shares the
 * HTTP server). Production (NODE_ENV=production or --prod): static files from dist/ (npm run build).
 */
export async function createClientHandler(
  httpServer: Server,
  prod: boolean,
): Promise<{ handler: RawHandler; close: () => Promise<void> }> {
  if (!prod) {
    const vite = await createViteServer({
      root,
      appType: "spa",
      server: {
        middlewareMode: true,
        hmr: { server: httpServer },
        // The state file holds tokens and server/ is not client code: never serve them.
        fs: { deny: ["**/data/**", "**/server/**", "**/scripts/**", "**/tests/**"] },
      },
    });
    return {
      handler: (req, res) => {
        // Belt and braces next to fs.deny: server-only trees are never served (data/state.json holds tokens).
        let pathname: string;
        try {
          pathname = decodeURIComponent((req.url ?? "/").split("?")[0] ?? "/").replaceAll(
            "\\",
            "/",
          );
        } catch {
          res.writeHead(400);
          res.end();
          return;
        }
        if (/(^|\/)(data|server|scripts|tests)(\/|$)/i.test(pathname)) {
          res.writeHead(404, { "content-type": "text/plain" });
          res.end("Not found");
          return;
        }
        vite.middlewares(req, res, () => {
          res.writeHead(404);
          res.end();
        });
      },
      close: () => vite.close(),
    };
  }
  const dist = join(root, "dist");
  return {
    handler: (req, res) => {
      const path = decodeURIComponent((req.url ?? "/").split("?")[0] ?? "/");
      let file = resolve(dist, "." + path);
      const rel = relative(dist, file);
      if (rel.startsWith("..") || isAbsolute(rel) || !existsSync(file) || !statSync(file).isFile())
        file = join(dist, "index.html");
      if (!existsSync(file)) {
        res.writeHead(404, { "content-type": "text/plain" });
        res.end("Client not built. Run `npm run build -w @cboard/proto-mvp`.");
        return;
      }
      res.writeHead(200, { "content-type": TYPES[extname(file)] ?? "application/octet-stream" });
      createReadStream(file).pipe(res);
    },
    close: () => Promise.resolve(),
  };
}
