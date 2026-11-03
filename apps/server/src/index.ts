import {
  createServer as httpServer,
  type IncomingMessage,
  type ServerResponse,
  type RequestListener,
} from "node:http";
import { createApiServer, type ApiOptions } from "@cboard/api";
import { CedarAuthorizationEvaluator } from "@cboard/authorization";
import { OperationService } from "@cboard/operation-service";

export interface ServerOptions extends Omit<ApiOptions, "service"> {
  service?: ApiOptions["service"];
  /** Return true after handling the request; false delegates to the legacy API. */
  handler?: (req: IncomingMessage, res: ServerResponse) => Promise<boolean>;
}

/** No sockets, database connections or signal handlers are created on import. */
export function createServer(options: ServerOptions) {
  const service =
    options.service ??
    new OperationService({
      db: options.db,
      evaluator: new CedarAuthorizationEvaluator(),
    });
  const legacy = createApiServer({ ...options, service });
  const listener = legacy.listeners("request")[0] as RequestListener;
  return httpServer((req, res) => {
    void (async () => {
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
      if (await options.handler?.(req, res)) return;
      listener.call(legacy, req, res);
    })().catch(() => {
      if (res.headersSent) res.destroy();
      else res.writeHead(500, { "content-type": "application/json" }).end('{"error":"INTERNAL"}');
    });
  });
}
