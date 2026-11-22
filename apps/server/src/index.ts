import {
  createServer as httpServer,
  type IncomingMessage,
  type ServerResponse,
  type RequestListener,
} from "node:http";
import { createApiServer, type ApiOptions } from "@cboard/api";
import { CedarAuthorizationEvaluator } from "@cboard/authorization";
import { createBoardSync, type BoardSync, type BoardSyncOptions } from "@cboard/board-sync";
import { OperationService } from "@cboard/operation-service";
import { HOSTED_HEADERS } from "./headers.js";
import { clientIp, createRequestLimiter, type RateLimitConfig, type TrustProxy } from "./limits.js";
import { createStaticHandler } from "./static.js";

export * from "./config.js";
export * from "./headers.js";
export * from "./limits.js";
export { createPool } from "./pool.js";
export { createStaticHandler, isReservedPath } from "./static.js";

export interface ServerOptions extends Omit<ApiOptions, "service"> {
  service?: ApiOptions["service"];
  /** Return true after handling the request; false delegates to the legacy API. */
  handler?: (req: IncomingMessage, res: ServerResponse) => Promise<boolean>;
  /** Board sync tuning (timeouts, rates, logger); identity and pool come from these options. */
  boardSync?: Omit<BoardSyncOptions, "pool" | "sessionSecret" | "allowedOrigins" | "now">;
  /**
   * A prebuilt board sync (same pool and session secret), for callers that also need its
   * `notifyChanged` (agent writes, T7). Takes precedence over `boardSync`.
   */
  boards?: BoardSync;
  /** Directory of the built web app; when set it is served with an SPA fallback. */
  webDist?: string;
  /** Hosted mode: HSTS, nosniff, referrer and framing headers on every response (CSP on HTML). */
  webSecurityHeaders?: boolean;
  /** Extra connect-src origins for the HTML CSP (the Supabase project origin). */
  connectSources?: readonly string[];
  /** Per-route rate limits (hosted). Absent: no limiting, so tests and local dev are unaffected. */
  rateLimits?: RateLimitConfig;
  /** How the client address is found for rate limits; default `none` (socket address only). */
  trustProxy?: TrustProxy;
}

/** No sockets, database connections or signal handlers are created on import. */
export function createServer(options: ServerOptions) {
  const service =
    options.service ??
    new OperationService({
      db: options.db,
      evaluator: new CedarAuthorizationEvaluator(),
    });
  // Device-flow limits key on the real client address, not the shared proxy hop.
  const legacy = createApiServer({
    clientIp: (req) => clientIp(req, options.trustProxy ?? "none"),
    ...options,
    service,
  });
  const listener = legacy.listeners("request")[0] as RequestListener;
  const boards =
    options.boards ??
    createBoardSync({
      ...options.boardSync,
      pool: options.db.pool,
      sessionSecret: options.sessionSecret,
      allowedOrigins: options.allowedOrigins ?? [],
      ...(options.now ? { now: options.now } : {}),
    });
  const web = options.webDist
    ? createStaticHandler(options.webDist, {
        securityHeaders: options.webSecurityHeaders === true,
        ...(options.connectSources ? { connectSources: options.connectSources } : {}),
      })
    : undefined;
  const clock = options.now;
  const limited = options.rateLimits
    ? createRequestLimiter({
        config: options.rateLimits,
        trust: options.trustProxy ?? "none",
        sessionSecret: options.sessionSecret,
        ...(clock ? { now: () => clock().getTime() } : {}),
      })
    : undefined;
  const server = httpServer((req, res) => {
    void (async () => {
      // Defaults merged into every writeHead below, so API, MCP, 429 and error responses carry them.
      if (options.webSecurityHeaders) {
        for (const [name, value] of Object.entries(HOSTED_HEADERS)) res.setHeader(name, value);
      }
      if (limited?.(req, res)) return;
      if (req.url?.split("?")[0] === "/healthz") {
        if (req.method !== "GET") {
          res.writeHead(405, { allow: "GET" }).end();
          return;
        }
        try {
          await options.db.pool.query("SELECT 1");
          res.writeHead(200, { "content-type": "application/json" }).end('{"ok":true}');
        } catch {
          res.writeHead(503, { "content-type": "application/json" }).end('{"ok":false}');
        }
        return;
      }
      if (await boards.handleRequest(req, res)) return;
      if (await options.handler?.(req, res)) return;
      if (web && (await web(req, res))) return;
      listener.call(legacy, req, res);
    })().catch(() => {
      if (res.headersSent) res.destroy();
      else res.writeHead(500, { "content-type": "application/json" }).end('{"error":"INTERNAL"}');
    });
  });
  // Board sockets: /ws/boards/{boardId}. Any other upgrade is refused.
  server.on("upgrade", (req: IncomingMessage, socket, head: Buffer) => {
    if (!boards.handleUpgrade(req, socket, head)) socket.destroy();
  });
  // Upgraded sockets outlive closeAllConnections(): close them with the server.
  const close = server.close.bind(server);
  // In-flight board work finishes first; the HTTP server stops listening right after.
  server.close = (callback?: (error?: Error) => void) => {
    void boards.close().then(
      () => close(callback),
      () => close(callback),
    );
    return server;
  };
  return server;
}
