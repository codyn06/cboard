import { randomBytes } from "node:crypto";
import type { Server } from "node:http";
import type { AddressInfo } from "node:net";
import { CSRF_HEADER, SESSION_COOKIE_NAME, mintSession, sessionKeyFrom } from "@cboard/api";
import { newId, type Uuid } from "@cboard/contracts";
import WebSocket from "ws";
import { createServer, type ServerOptions } from "../../apps/server/dist/index.js";
import {
  boardSocketPath,
  encode,
  parseServerMessage,
  type ClientMessage,
  type ServerMessage,
  type WireElement,
} from "@cboard/board-protocol";
import { createBoardSync, type BoardSync } from "@cboard/board-sync";
import type { World } from "./harness.js";

export type Role = "owner" | "admin" | "editor" | "viewer";

export interface BoardServer {
  readonly origin: string;
  readonly logs: { event: string; fields: Record<string, unknown> }[];
  /** The BoardSync instance injected into the server (T7 calls notifyChanged on it). */
  readonly boards: BoardSync;
  login(userId: string, ttlSeconds?: number): { cookie: string; csrf: string };
  socketUrl(boardId: string): string;
  close(): Promise<void>;
}

/** Starts the real composed API server (apps/server) on an ephemeral port. */
export async function startBoardServer(
  w: World,
  tuning: ServerOptions["boardSync"] & { now?: () => Date } = {},
): Promise<BoardServer> {
  const secret = randomBytes(48);
  const key = sessionKeyFrom(secret);
  const logs: BoardServer["logs"] = [];
  let origin = "";
  // Filled after listen: the allow-list must contain the ephemeral origin (read per request).
  const allowedOrigins: string[] = [];
  const boards = createBoardSync({
    log: (event, fields) => logs.push({ event, fields }),
    ...tuning,
    pool: w.db.pool,
    sessionSecret: secret,
    allowedOrigins,
  });
  const server: Server = createServer({
    db: w.db,
    sessionSecret: secret,
    allowedOrigins,
    boards,
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  origin = `http://127.0.0.1:${String((server.address() as AddressInfo).port)}`;
  allowedOrigins.push(origin);
  return {
    get origin() {
      return origin;
    },
    logs,
    boards,
    login(userId, ttlSeconds) {
      const minted = mintSession(
        key,
        userId as Uuid,
        ttlSeconds === undefined ? {} : { ttlSeconds },
      );
      return {
        cookie: `${SESSION_COOKIE_NAME}=${minted.cookieValue}`,
        csrf: minted.csrfToken,
      };
    },
    socketUrl: (boardId) => origin.replace("http", "ws") + boardSocketPath(boardId),
    close: () =>
      new Promise<void>((resolve, reject) => {
        server.closeAllConnections();
        server.close((error) => {
          if (error) reject(error);
          else resolve();
        });
      }),
  };
}

export { CSRF_HEADER };

export interface Fixture {
  projectId: string;
  human: string;
  ai: string;
  users: Record<string, string>;
}

/** A project with default boards and members written as the migration owner. */
export async function seedProject(
  w: World,
  visibility: "private" | "public",
  members: Record<string, Role>,
): Promise<Fixture> {
  const projectId = newId();
  const users: Record<string, string> = {};
  for (const name of Object.keys(members)) users[name] = newId();
  const ownerId = users["owner"] ?? newId();
  await w.owner.query("INSERT INTO projects VALUES($1,'board sync test',$2,$3)", [
    projectId,
    visibility,
    ownerId,
  ]);
  for (const [name, role] of Object.entries(members)) {
    await w.owner.query("INSERT INTO project_members VALUES($1,$2,$3,NULL)", [
      projectId,
      users[name],
      role,
    ]);
  }
  const { rows } = await w.owner.query<{ id: string; surface: string }>(
    "SELECT id, surface FROM whiteboards WHERE project_id=$1",
    [projectId],
  );
  const human = rows.find((r) => r.surface === "human")?.id;
  const ai = rows.find((r) => r.surface === "ai")?.id;
  if (!human || !ai) throw new Error("default boards missing");
  return { projectId, human, ai, users };
}

export function element(
  id: string,
  version: number,
  versionNonce: number,
  extra: Record<string, unknown> = {},
): WireElement {
  return {
    id,
    type: "rectangle",
    version,
    versionNonce,
    index: "a0",
    isDeleted: false,
    x: 0,
    y: 0,
    width: 10,
    height: 10,
    ...extra,
  };
}

type Ack = Extract<ServerMessage, { type: "ack" }>;

/**
 * Test client with a minimal Excalidraw-like local model: snapshot replaces, deltas and
 * rejected `current` copies are adopted when not older, acks adopt the stored copy.
 */
export class Client {
  readonly messages: ServerMessage[] = [];
  /** Every message received, never consumed. */
  readonly history: ServerMessage[] = [];
  readonly state = new Map<string, WireElement>();
  lastSeq: number | null = null;
  readonly closed: Promise<{ code: number; reason: string }>;
  readonly opened: Promise<void>;
  private waiters: (() => void)[] = [];
  private opCounter = 0;

  private constructor(readonly ws: WebSocket) {
    this.closed = new Promise((resolve) => {
      ws.on("close", (code, reason) => {
        resolve({ code, reason: reason.toString() });
        this.wake();
      });
    });
    this.opened = new Promise((resolve, reject) => {
      ws.once("open", () => {
        resolve();
      });
      ws.once("error", reject);
    });
    ws.on("error", () => undefined);
    ws.on("message", (data: Buffer) => {
      const parsed = parseServerMessage(data.toString("utf8"));
      if (!parsed.ok) throw new Error(`unparseable server message: ${data.toString("utf8")}`);
      this.apply(parsed.message);
      this.messages.push(parsed.message);
      this.history.push(parsed.message);
      this.wake();
    });
  }

  static connect(
    url: string,
    options: { cookie?: string; origin?: string; headers?: Record<string, string> } = {},
  ): Client {
    const headers: Record<string, string> = { ...options.headers };
    if (options.cookie) headers["cookie"] = options.cookie;
    return new Client(
      new WebSocket(url, {
        headers,
        ...(options.origin === undefined ? {} : { origin: options.origin }),
      }),
    );
  }

  private wake() {
    const waiters = this.waiters;
    this.waiters = [];
    for (const waiter of waiters) waiter();
  }

  private apply(message: ServerMessage) {
    if (message.type === "snapshot") {
      if (this.lastSeq === null) this.state.clear();
      for (const e of message.elements) this.adopt(e);
      this.lastSeq = Math.max(this.lastSeq ?? 0, message.seq);
    } else if (message.type === "delta") {
      for (const e of message.elements) this.adopt(e);
      this.lastSeq = Math.max(this.lastSeq ?? 0, message.seq);
    } else if (message.type === "ack") {
      for (const a of message.accepted) if (a.element) this.state.set(a.id, a.element);
      for (const r of message.rejected) {
        if (r.current) this.state.set(r.id, r.current);
        else this.state.delete(r.id);
      }
      this.lastSeq = Math.max(this.lastSeq ?? 0, message.seq);
    }
  }

  private adopt(e: WireElement) {
    const local = this.state.get(e.id);
    if (!local || e.version >= local.version) this.state.set(e.id, e);
  }

  send(message: ClientMessage | Record<string, unknown>) {
    this.ws.send(encode(message as ClientMessage));
  }

  sendRaw(data: string | Buffer, binary = false) {
    this.ws.send(data, { binary });
  }

  /** Waits for the first unconsumed message matching `type` (and `match`), then consumes it. */
  async next<T extends ServerMessage["type"]>(
    type: T,
    match: (m: Extract<ServerMessage, { type: T }>) => boolean = () => true,
    timeoutMs = 5000,
  ): Promise<Extract<ServerMessage, { type: T }>> {
    const deadline = Date.now() + timeoutMs;
    for (;;) {
      const index = this.messages.findIndex(
        (m) => m.type === type && match(m as Extract<ServerMessage, { type: T }>),
      );
      if (index >= 0) {
        return this.messages.splice(index, 1)[0] as Extract<ServerMessage, { type: T }>;
      }
      const remaining = deadline - Date.now();
      if (remaining <= 0 || this.ws.readyState === WebSocket.CLOSED)
        throw new Error(`timed out waiting for ${type}`);
      await new Promise<void>((resolve) => {
        const timer = setTimeout(resolve, remaining);
        this.waiters.push(() => {
          clearTimeout(timer);
          resolve();
        });
      });
    }
  }

  async hello(lastSeq: number | null = null) {
    await this.opened;
    this.send({ type: "hello", protocol: 1, lastSeq });
    return this.next("snapshot");
  }

  /** Sends one ops batch, applying it optimistically to the local model. */
  ops(elements: WireElement[]): string {
    const clientOpId = `op-${String(++this.opCounter)}`;
    for (const e of elements) this.state.set(e.id, e);
    this.send({ type: "ops", clientOpId, elements });
    return clientOpId;
  }

  ack(clientOpId: string): Promise<Ack> {
    return this.next("ack", (m) => m.clientOpId === clientOpId);
  }

  /** Round trip: every message the server sent before the pong has been received. */
  async barrier() {
    this.send({ type: "ping" });
    await this.next("pong");
  }

  close() {
    this.ws.close();
    return this.closed;
  }
}

export function sorted(state: Map<string, WireElement>) {
  return [...state.values()]
    .map((e) => ({ id: e.id, version: e.version, versionNonce: e.versionNonce }))
    .sort((a, b) => a.id.localeCompare(b.id));
}
