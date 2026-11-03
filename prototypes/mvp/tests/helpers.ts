/* eslint-disable @typescript-eslint/no-unsafe-assignment, @typescript-eslint/no-explicit-any, @typescript-eslint/no-base-to-string -- test code reads untyped JSON responses */
import type { AddressInfo } from "node:net";
import { WebSocket } from "ws";
import type { ServerMessage } from "../shared/types";
import { createApp, type App } from "../server/app";
import { seedStore } from "../server/seed";
import { createStore, type Store } from "../server/store";

export interface TestServer {
  store: Store;
  app: App;
  base: string;
  port: number;
  close: () => Promise<void>;
}

export async function startServer(): Promise<TestServer> {
  const store = createStore();
  seedStore(store);
  const app = createApp({ store });
  await new Promise<void>((resolve) => app.listen(0, "127.0.0.1", resolve));
  const port = (app.address() as AddressInfo).port;
  return {
    store,
    app,
    port,
    base: `http://127.0.0.1:${String(port)}`,
    close: () =>
      new Promise<void>((resolve) => {
        app.sync.close();
        app.closeAllConnections();
        app.close(() => {
          resolve();
        });
      }),
  };
}

export interface ReqOptions {
  user?: string;
  token?: string;
  body?: unknown;
  method?: string;
  origin?: string | null;
}

export async function api(
  srv: TestServer,
  path: string,
  opts: ReqOptions = {},
): Promise<{ status: number; json: any; text: string }> {
  const headers: Record<string, string> = {};
  if (opts.user) headers.cookie = `mvp_user=${opts.user}`;
  if (opts.token) headers.authorization = `Bearer ${opts.token}`;
  const method = opts.method ?? (opts.body === undefined ? "GET" : "POST");
  if (method !== "GET" && !opts.token && opts.origin !== null)
    headers.origin = opts.origin ?? srv.base;
  if (opts.body !== undefined) headers["content-type"] = "application/json";
  const res = await fetch(srv.base + path, {
    method,
    headers,
    ...(opts.body === undefined ? {} : { body: JSON.stringify(opts.body) }),
  });
  const text = await res.text();
  let json: any = null;
  try {
    json = JSON.parse(text);
  } catch {
    /* not json */
  }
  return { status: res.status, json, text };
}

export interface WsClient {
  ws: WebSocket;
  messages: ServerMessage[];
  send: (msg: unknown) => void;
  waitFor: (pred: (m: ServerMessage) => boolean, ms?: number) => Promise<ServerMessage>;
  close: () => void;
}

export async function connectWs(
  srv: TestServer,
  boardId: string,
  opts: { user?: string; token?: string } = {},
): Promise<WsClient> {
  const headers: Record<string, string> = { origin: srv.base };
  if (opts.user) headers.cookie = `mvp_user=${opts.user}`;
  const query = opts.token ? `?token=${opts.token}` : "";
  const ws = new WebSocket(`ws://127.0.0.1:${String(srv.port)}/ws/boards/${boardId}${query}`, {
    headers,
  });
  const messages: ServerMessage[] = [];
  const waiters: { pred: (m: ServerMessage) => boolean; resolve: (m: ServerMessage) => void }[] =
    [];
  ws.on("message", (raw) => {
    const msg = JSON.parse(String(raw)) as ServerMessage;
    messages.push(msg);
    for (const w of [...waiters]) {
      if (w.pred(msg)) {
        waiters.splice(waiters.indexOf(w), 1);
        w.resolve(msg);
      }
    }
  });
  await new Promise<void>((resolve, reject) => {
    ws.once("open", () => {
      resolve();
    });
    ws.once("error", reject);
    ws.once("unexpected-response", (_req, res) => {
      reject(new Error(`HTTP ${String(res.statusCode)}`));
    });
  });
  return {
    ws,
    messages,
    send: (msg) => {
      ws.send(JSON.stringify(msg));
    },
    waitFor: (pred, ms = 3000) => {
      const existing = messages.find(pred);
      if (existing) return Promise.resolve(existing);
      return new Promise((resolve, reject) => {
        const t = setTimeout(() => {
          reject(new Error("timeout waiting for message"));
        }, ms);
        waiters.push({
          pred,
          resolve: (m) => {
            clearTimeout(t);
            resolve(m);
          },
        });
      });
    },
    close: () => {
      ws.close();
    },
  };
}

export const sleep = (ms: number): Promise<void> =>
  new Promise((r) => {
    setTimeout(r, ms);
  });
