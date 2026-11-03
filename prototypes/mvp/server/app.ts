import { createServer, type IncomingMessage, type Server, type ServerResponse } from "node:http";
import { handleApi } from "./http";
import type { Store } from "./store";
import { attachSync, type Sync } from "./sync";

export type RawHandler = (req: IncomingMessage, res: ServerResponse) => void | Promise<void>;

export interface AppOptions {
  store: Store;
  /** Extra loopback ports allowed as browser Origin (Vite dev server). */
  allowedOriginPorts?: number[];
  /** STEP 3 hook: handler for `/mcp` (Streamable HTTP). Not mounted when omitted. */
  mcpHandler?: RawHandler;
  /** STEP 2 hook: Vite middleware (dev) or static file server (built) for every non-/api, non-/mcp request. */
  clientHandler?: RawHandler;
}

export interface App extends Server {
  sync: Sync;
}

export function createApp(options: AppOptions): App {
  const { store } = options;
  const apiOptions = options.allowedOriginPorts
    ? { allowedOriginPorts: options.allowedOriginPorts }
    : {};
  const server = createServer((req, res) => {
    void (async () => {
      try {
        if (await handleApi(store, req, res, apiOptions)) return;
        const path = (req.url ?? "/").split("?")[0] ?? "/";
        // ---- STEP 3 HOOK: MCP endpoint -------------------------------------
        if (path === "/mcp" && options.mcpHandler) {
          await options.mcpHandler(req, res);
          return;
        }
        // ---- STEP 2 HOOK: Vite middleware (dev) / static files (built) ------
        if (options.clientHandler) {
          await options.clientHandler(req, res);
          return;
        }
        res.writeHead(404, { "content-type": "text/plain" });
        res.end("Not found (client not mounted).");
      } catch (e) {
        console.error(e);
        if (!res.headersSent) res.writeHead(500);
        res.end();
      }
    })();
  }) as App;
  server.sync = attachSync(
    server,
    store,
    options.allowedOriginPorts ? { allowedOriginPorts: options.allowedOriginPorts } : {},
  );
  server.on("close", () => {
    server.sync.close();
  });
  return server;
}
