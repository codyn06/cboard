import { access } from "node:fs/promises";
import type { Server } from "node:http";
import { join, resolve } from "node:path";
import { Db } from "@cboard/postgres";
import { createGraphHandler } from "@cboard/mcp";
import { createBoardSync } from "@cboard/board-sync";
import { createSnapshotRenderer } from "@cboard/board-snapshot";
import {
  createOAuthTokenVerifier,
  createSupabaseAccountProvisioner,
  createSupabaseVerifier,
  supabaseIssuer,
  type AuthOptions,
} from "@cboard/api";
import { parseConfig, type ServerConfig, type SupabaseConfig } from "./config.js";
import { createServer } from "./index.js";
import { createPool } from "./pool.js";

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

/**
 * The resource URL is stored in the database next to the access token hook's copy (Supabase
 * postgres database); when it differs from the server's configuration, OAuth tokens are likely
 * refused. Say so at boot. The runtime
 * role cannot read the table, so this uses a SECURITY DEFINER function.
 */
async function warnOnResourceMismatch(pool: ReturnType<typeof createPool>, resource: string) {
  try {
    const { rows } = await pool.query<{ resource: string | null }>(
      "SELECT cboard_oauth_resource() AS resource",
    );
    const stored = rows[0]?.resource ?? null;
    if (stored !== resource) {
      console.warn(
        stored === null
          ? "MCP OAuth is on but oauth_resource_config has no row. Store the /mcp URL there (docs/runbooks/hosting.md, MCP OAuth)."
          : "MCP OAuth: oauth_resource_config.resource differs from CBOARD_MCP_RESOURCE. If the access token hook uses the old URL too, OAuth tokens are refused (docs/runbooks/hosting.md, MCP OAuth).",
      );
    }
  } catch {
    console.warn("MCP OAuth: could not read oauth_resource_config to check the resource URL.");
  }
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
  const pool = createPool(config);
  const db = new Db(pool);
  let server: Server | undefined;
  try {
    await db.pool.query("SELECT 1");
    if (config.mcpOAuth) await warnOnResourceMismatch(pool, config.mcpOAuth.resource);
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
        // Present only with CBOARD_MCP_OAUTH=1 (parseConfig guarantees Supabase is configured then).
        ...(config.mcpOAuth && config.supabase
          ? {
              oauth: {
                resource: config.mcpOAuth.resource,
                issuer: supabaseIssuer(config.supabase.url),
                verifier: createOAuthTokenVerifier({
                  issuer: supabaseIssuer(config.supabase.url),
                  audience: config.mcpOAuth.resource,
                }),
              },
            }
          : {}),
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
      ...(config.mcpOAuth ? { oauth: true } : {}),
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
