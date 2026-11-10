import pg from "pg";
import { access } from "node:fs/promises";
import type { Server } from "node:http";
import { join, resolve } from "node:path";
import { Db } from "@cboard/postgres";
import { createGraphHandler } from "@cboard/mcp";
import { createBoardSync } from "@cboard/board-sync";
import { createSnapshotRenderer } from "@cboard/board-snapshot";
import {
  createSupabaseAccountProvisioner,
  createSupabaseVerifier,
  supabaseIssuer,
  type AuthOptions,
} from "@cboard/api";
import { parseConfig, poolConfigFor, type ServerConfig, type SupabaseConfig } from "./config.js";
import { createServer } from "./index.js";

/** Supabase sign-in: JWKS verification, public config, and invitee accounts (server key only). */
function authOptions(supabase: SupabaseConfig): AuthOptions {
  return {
    verifier: createSupabaseVerifier({ issuer: supabaseIssuer(supabase.url) }),
    publicConfig: {
      supabaseUrl: supabase.url,
      publishableKey: supabase.publishableKey,
      emailSignIn: supabase.emailSignIn,
    },
    ...(supabase.secretKey
      ? {
          accountProvisioner: createSupabaseAccountProvisioner({
            projectUrl: supabase.url,
            secretKey: supabase.secretKey,
          }),
        }
      : {}),
  };
}

async function main() {
  // Configuration errors are safe to print: they never contain secret values or the database URL.
  const config: ServerConfig = parseConfig(process.env);
  const { sessionSecret, allowedOrigins } = config;
  const webDist = config.webDist ? resolve(config.webDist) : undefined;
  if (config.hosted && webDist) {
    await access(join(webDist, "index.html")).catch(() => {
      throw new Error("CBOARD_WEB_DIST has no index.html; build the web app first");
    });
  }
  const pool = new pg.Pool({
    ...poolConfigFor(config),
    connectionTimeoutMillis: 5000,
    query_timeout: 5000,
  });
  // query_timeout only abandons a statement client-side; Postgres keeps running it, holding
  // its locks. Cancel server-side first (statement_timeout < query_timeout) so ROLLBACK
  // works, and end any session left idle mid-transaction. SET rather than startup parameters,
  // which hosted poolers may reject. Queued before the first query on each new connection.
  pool.on("connect", (client) => {
    client
      .query("SET statement_timeout = 4500; SET idle_in_transaction_session_timeout = 30000")
      .catch((error: unknown) => {
        console.error("cboard: could not set session timeouts:", (error as Error).message);
      });
  });
  const db = new Db(pool);
  let server: Server | undefined;
  try {
    await db.pool.query("SELECT 1");
    const boards = createBoardSync({ pool: db.pool, sessionSecret, allowedOrigins });
    // Local-only (2026-11-04): Playwright's installed Chromium, launched on first snapshot.
    // CBOARD_SNAPSHOTS=off disables it (hosted mode: off unless CBOARD_SNAPSHOTS=on); a missing
    // browser or page answers SNAPSHOT_UNAVAILABLE.
    const snapshots = config.snapshots
      ? createSnapshotRenderer({
          ...(process.env["CBOARD_SNAPSHOT_CHROMIUM"]
            ? { executablePath: process.env["CBOARD_SNAPSHOT_CHROMIUM"] }
            : {}),
        })
      : undefined;
    server = createServer({
      db,
      sessionSecret,
      boards,
      handler: createGraphHandler({
        pool: db.pool,
        sessionSecret,
        notifyBoardChanged: (boardId) => boards.notifyChanged(boardId),
        ...(snapshots ? { snapshots } : {}),
        ...config.mcp,
      }),
      allowedOrigins,
      ...(config.devMintToken ? { devMintToken: config.devMintToken } : {}),
      ...(config.secureCookies ? { secureCookies: true } : {}),
      ...(webDist ? { webDist } : {}),
      ...(config.hosted ? { webSecurityHeaders: true } : {}),
      ...(config.supabase ? { connectSources: [config.supabase.url] } : {}),
      ...(config.rateLimits ? { rateLimits: config.rateLimits } : {}),
      trustProxy: config.trustProxy,
      ...(config.supabase ? { auth: authOptions(config.supabase) } : {}),
    });
    const activeServer = server;
    let closing = false;
    const shutdown = () => {
      if (closing) return;
      closing = true;
      const deadline = setTimeout(() => server?.closeAllConnections(), 5000);
      deadline.unref();
      void snapshots?.close().catch(() => undefined);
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
      activeServer.listen(config.port, config.host, resolve);
    });
    console.log(
      `cboard API ${config.hosted ? "(hosted) " : ""}http://${config.host}:${String(config.port)}`,
    );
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
