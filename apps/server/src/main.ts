import pg from "pg";
import type { Server } from "node:http";
import { Db } from "@cboard/postgres";
import { createGraphHandler } from "@cboard/mcp";
import { createBoardSync } from "@cboard/board-sync";
import { createServer } from "./index.js";

async function main() {
  const connectionString = process.env["CBOARD_PG_RUNTIME_URL"];
  const sessionSecret = process.env["CBOARD_API_SESSION_SECRET"];
  if (!connectionString || !sessionSecret || Buffer.byteLength(sessionSecret) < 32) {
    throw new Error("CBOARD_PG_RUNTIME_URL and a 32+ byte CBOARD_API_SESSION_SECRET are required");
  }
  const port = Number(process.env["CBOARD_API_PORT"] ?? "5394");
  if (!Number.isInteger(port) || port < 1 || port > 65535) throw new Error("Invalid API port");
  const db = new Db(
    new pg.Pool({ connectionString, connectionTimeoutMillis: 5000, query_timeout: 5000 }),
  );
  let server: Server | undefined;
  try {
    await db.pool.query("SELECT 1");
    const devMintToken = process.env["CBOARD_API_DEV_MINT_TOKEN"];
    const allowedOrigins = [process.env["CBOARD_WEB_ORIGIN"] ?? "http://127.0.0.1:5393"];
    const boards = createBoardSync({ pool: db.pool, sessionSecret, allowedOrigins });
    server = createServer({
      db,
      sessionSecret,
      boards,
      handler: createGraphHandler({
        pool: db.pool,
        sessionSecret,
        notifyBoardChanged: (boardId) => boards.notifyChanged(boardId),
      }),
      allowedOrigins,
      ...(devMintToken ? { devMintToken } : {}),
    });
    const activeServer = server;
    let closing = false;
    const shutdown = () => {
      if (closing) return;
      closing = true;
      const deadline = setTimeout(() => server?.closeAllConnections(), 5000);
      deadline.unref();
      server?.close(() => {
        clearTimeout(deadline);
        void db.close().catch(() => {
          process.exitCode = 1;
        });
      });
    };
    process.once("SIGINT", shutdown);
    process.once("SIGTERM", shutdown);
    await new Promise<void>((resolve, reject) => {
      activeServer.once("error", reject);
      activeServer.listen(port, "127.0.0.1", resolve);
    });
    console.log(`cboard API http://127.0.0.1:${String(port)}`);
  } catch {
    server?.close();
    await db.close();
    throw new Error("API startup failed; check database availability and configuration");
  }
}
void main().catch((error: unknown) => {
  console.error(error instanceof Error ? error.message : "API startup failed");
  process.exitCode = 1;
});
