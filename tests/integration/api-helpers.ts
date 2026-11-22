import { randomBytes } from "node:crypto";
import type { Server } from "node:http";
import type { AddressInfo } from "node:net";
import { CedarAuthorizationEvaluator } from "@cboard/authorization";
import {
  CSRF_HEADER,
  SESSION_COOKIE_NAME,
  createApiServer,
  csrfTokenFor,
  mintSession,
  sessionKeyFrom,
  type ApiOptions,
} from "@cboard/api";
import type { Uuid } from "@cboard/contracts";
import { OperationService } from "@cboard/operation-service";
import type { World } from "./harness.js";

export interface Login {
  readonly cookie: string;
  readonly csrf: string;
  readonly cookieValue: string;
}

export interface RequestOptions {
  login?: Login | null;
  body?: unknown;
  rawBody?: string;
  /** Header overrides; `undefined` removes a default. */
  headers?: Record<string, string | undefined>;
}

export interface ApiResponse {
  status: number;
  headers: Headers;
  text: string;
  json: unknown;
}

export interface RunningApi {
  readonly origin: string;
  close(): Promise<void>;
  /** A valid session cookie and CSRF token for a principal (test-side dev minting). */
  login(principal: Uuid, options?: { now?: Date; ttlSeconds?: number }): Login;
  request(
    method: "GET" | "POST" | "DELETE" | "PATCH" | "PUT",
    path: string,
    options?: RequestOptions,
  ): Promise<ApiResponse>;
}

export async function startApi(
  w: World,
  overrides: Partial<Omit<ApiOptions, "db" | "sessionSecret">> = {},
): Promise<RunningApi> {
  const secret = randomBytes(48);
  const key = sessionKeyFrom(secret);
  const service =
    overrides.service ??
    new OperationService({ db: w.db, evaluator: new CedarAuthorizationEvaluator() });
  const server: Server = createApiServer({
    db: w.db,
    sessionSecret: secret,
    ...overrides,
    service,
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const origin = `http://127.0.0.1:${String((server.address() as AddressInfo).port)}`;

  return {
    origin,
    login(principal, options = {}) {
      const minted = mintSession(key, principal, options);
      return {
        cookie: `${SESSION_COOKIE_NAME}=${minted.cookieValue}`,
        cookieValue: minted.cookieValue,
        csrf: csrfTokenFor(key, minted.claims.session_id),
      };
    },
    close: () =>
      new Promise<void>((resolve, reject) => {
        server.closeAllConnections();
        server.close((error) => {
          if (error) reject(error);
          else resolve();
        });
      }),
    async request(method, path, options = {}) {
      const headers: Record<string, string | undefined> = { origin };
      if (method !== "GET") headers["content-type"] = "application/json";
      if (options.login) {
        headers["cookie"] = options.login.cookie;
        if (method !== "GET") headers[CSRF_HEADER] = options.login.csrf;
      }
      Object.assign(headers, options.headers);
      const clean: Record<string, string> = {};
      for (const [name, value] of Object.entries(headers)) {
        if (value !== undefined) clean[name] = value;
      }
      const body =
        options.rawBody ?? (options.body === undefined ? undefined : JSON.stringify(options.body));
      const response = await fetch(`${origin}${path}`, {
        method,
        headers: clean,
        ...(body === undefined ? {} : { body }),
      });
      const text = await response.text();
      let json: unknown;
      try {
        json = JSON.parse(text);
      } catch {
        json = null;
      }
      return { status: response.status, headers: response.headers, text, json };
    },
  };
}
