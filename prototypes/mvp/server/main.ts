import { dirname, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { createApp, type RawHandler } from "./app";
import { createClientHandler } from "./client-host";
import { createMcpHandler } from "./mcp";
import { SEED_TOKENS, seedStore } from "./seed";
import { createStore } from "./store";

export { createApp } from "./app";
export type { App, AppOptions } from "./app";

const here = dirname(fileURLToPath(import.meta.url));

async function run(): Promise<void> {
  const port = Number(process.env.CBOARD_MVP_PORT ?? 5400);
  const store = createStore({ file: resolve(here, "../data/state.json") });
  seedStore(store);
  const host: { handler?: RawHandler } = {};
  const app = createApp({
    store,
    mcpHandler: createMcpHandler(store),
    clientHandler: (req, res) => {
      if (host.handler) return host.handler(req, res);
      res.writeHead(503);
      res.end("Client starting.");
    },
  });
  const prod = process.env.NODE_ENV === "production" || process.argv.includes("--prod");
  host.handler = (await createClientHandler(app, prod)).handler;
  app.listen(port, "127.0.0.1", () => {
    console.log(`cboard MVP prototype on http://127.0.0.1:${String(port)}`);
    console.log(
      `seed tokens: ${SEED_TOKENS.private} (private), ${SEED_TOKENS.public} (public), ${SEED_TOKENS.cboard} (cboard)`,
    );
  });
  const stop = (): void => {
    store.flush();
    process.exit(0);
  };
  process.on("SIGINT", stop);
  process.on("SIGTERM", stop);
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) void run();
