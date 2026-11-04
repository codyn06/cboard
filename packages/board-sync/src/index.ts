import { randomUUID } from "node:crypto";
import type { IncomingMessage, ServerResponse } from "node:http";
import type { Duplex } from "node:stream";
import {
  CLOSE,
  LIMITS,
  PROTOCOL_VERSION,
  WS_PATH_PREFIX,
  encode,
  parseClientMessage,
  type ClientMessage,
  type Mode,
  type PresencePeer,
  type ServerMessage,
  type Surface,
} from "@cboard/board-protocol";
import type pg from "pg";
import { WebSocket, WebSocketServer, type RawData } from "ws";
import { createHttpHandler } from "./http.js";
import { createIdentity } from "./identity.js";
import { applyOps, boardAccess, current, refusedAck, snapshot } from "./store.js";

export { modeFor } from "./store.js";

/**
 * Board sync server (T4): WebSocket relay over Postgres element rows plus the board HTTP
 * routes. Protocol and limits: packages/board-protocol. Agents never get a socket.
 *
 * Defaults (documented, override per deployment or test):
 * - permission push: every open socket's membership is re-read every `permissionPollMs`
 *   (2 s); revocation closes with CLOSE.forbidden, a role change sends `perm`. Each ops
 *   batch also re-reads permission inside its write transaction (no cache), so a removed
 *   user's next batch is refused at once.
 * - ops rate: token bucket, `opsRate` 30 batches/s, burst 60; over the limit a batch is
 *   answered with an ack rejecting every element as `rate_limited` (nothing written).
 * - message rate: `messageRate` 120 frames/s, burst 240, of any type; over it the socket is
 *   closed with CLOSE.rateLimited.
 * - presence: relayed, never persisted; per board coalesced to one broadcast per
 *   `presenceIntervalMs` (50 ms), each peer's latest state only.
 * - heartbeat: protocol-level ping every `heartbeatMs` (30 s); a socket that misses one
 *   pong is terminated.
 */
export interface BoardSyncOptions {
  pool: pg.Pool;
  sessionSecret: string | Uint8Array;
  /** Read on every request: Origins allowed to open sockets and send PUTs. */
  allowedOrigins?: readonly string[];
  now?: () => Date;
  helloTimeoutMs?: number;
  permissionPollMs?: number;
  presenceIntervalMs?: number;
  heartbeatMs?: number;
  opsRate?: { perSecond: number; burst: number };
  messageRate?: { perSecond: number; burst: number };
  /** Structured events (dropped read-only ops, refused connections, internal errors). */
  log?: (event: string, fields: Record<string, unknown>) => void;
}

export interface BoardSync {
  /** Returns false when the request is not for a board socket path. */
  handleUpgrade(req: IncomingMessage, socket: Duplex, head: Buffer): boolean;
  /** Board HTTP routes; returns false when the path is not one of them. */
  handleRequest(req: IncomingMessage, res: ServerResponse): Promise<boolean>;
  /** Closes every socket (1001) and stops timers. */
  close(): void;
}

class Bucket {
  private tokens: number;
  private last = Date.now();
  constructor(private readonly rate: { perSecond: number; burst: number }) {
    this.tokens = rate.burst;
  }
  take(): boolean {
    const now = Date.now();
    this.tokens = Math.min(
      this.rate.burst,
      this.tokens + ((now - this.last) / 1000) * this.rate.perSecond,
    );
    this.last = now;
    if (this.tokens < 1) return false;
    this.tokens -= 1;
    return true;
  }
}

interface Connection {
  id: string;
  ws: WebSocket;
  boardId: string;
  userId: string | null;
  surface: Surface;
  mode: Mode | null;
  /** True once the hello snapshot was sent; deltas and presence go to ready sockets only. */
  ready: boolean;
  closing: boolean;
  alive: boolean;
  presence: PresencePeer | null;
  /** Serializes this socket's message handling. */
  chain: Promise<void>;
  checking: boolean;
  ops: Bucket;
  messages: Bucket;
}

interface Room {
  connections: Set<Connection>;
  /** Serializes snapshots and writes per board so deltas reach sockets in commit order. */
  chain: Promise<void>;
  presenceTimer: NodeJS.Timeout | null;
}

const noop = () => undefined;

export function createBoardSync(options: BoardSyncOptions): BoardSync {
  const allowedOrigins = options.allowedOrigins ?? [];
  const now = options.now ?? (() => new Date());
  const helloTimeoutMs = options.helloTimeoutMs ?? LIMITS.helloTimeoutMs;
  const presenceIntervalMs = options.presenceIntervalMs ?? 50;
  const opsRate = options.opsRate ?? { perSecond: 30, burst: 60 };
  const messageRate = options.messageRate ?? { perSecond: 120, burst: 240 };
  const log =
    options.log ??
    ((event: string, fields: Record<string, unknown>) => {
      console.warn(JSON.stringify({ component: "board-sync", event, ...fields }));
    });
  const identity = createIdentity({
    sessionSecret: options.sessionSecret,
    allowedOrigins,
    now,
  });
  // Frames above maxMessageBytes are closed with CLOSE.tooLarge by parseClientMessage; the
  // ws payload cap is only a backstop (UTF-16 length can exceed the UTF-8 limit check order).
  const wss = new WebSocketServer({
    noServer: true,
    maxPayload: LIMITS.maxMessageBytes * 4,
    perMessageDeflate: false,
  });
  const rooms = new Map<string, Room>();
  const all = new Set<Connection>();

  const send = (c: Connection, message: ServerMessage) => {
    if (c.ws.readyState === WebSocket.OPEN && !c.closing) c.ws.send(encode(message));
  };
  const close = (c: Connection, code: number, reason: string) => {
    if (c.closing) return;
    c.closing = true;
    c.ws.close(code, reason);
  };
  const room = (boardId: string): Room => {
    let r = rooms.get(boardId);
    if (!r) {
      r = { connections: new Set(), chain: Promise.resolve(), presenceTimer: null };
      rooms.set(boardId, r);
    }
    return r;
  };
  const enqueue = (c: Connection, task: () => Promise<void>) => {
    c.chain = c.chain.then(task).catch((error: unknown) => {
      log("internal_error", {
        boardId: c.boardId,
        connectionId: c.id,
        message: error instanceof Error ? error.message : String(error),
      });
      close(c, 1011, "internal_error");
    });
  };
  /** Runs `task` in the board's serial chain and resolves with its result. */
  const onBoard = <T>(boardId: string, task: () => Promise<T>): Promise<T> => {
    const r = room(boardId);
    const result = r.chain.then(task);
    r.chain = result.then(noop, noop);
    return result;
  };

  const schedulePresence = (boardId: string) => {
    const r = rooms.get(boardId);
    if (!r || r.presenceTimer) return;
    r.presenceTimer = setTimeout(() => {
      r.presenceTimer = null;
      const peers = [...r.connections].filter((c) => c.ready && c.presence);
      for (const c of r.connections) {
        if (!c.ready) continue;
        send(c, {
          type: "presence",
          peers: peers.filter((p) => p !== c).map((p) => p.presence as PresencePeer),
        });
      }
    }, presenceIntervalMs);
  };

  /** Applies a permission decision: revoke (close) or push `perm` on change. */
  const applyMode = (c: Connection, mode: Mode | null) => {
    if (mode === null) {
      close(c, CLOSE.forbidden, "permission_revoked");
      return false;
    }
    if (mode !== c.mode) {
      c.mode = mode;
      if (c.ready) send(c, { type: "perm", mode });
    }
    return true;
  };

  async function handleOps(c: Connection, message: Extract<ClientMessage, { type: "ops" }>) {
    const { clientOpId, elements } = message;
    if (!c.ops.take()) {
      const state = await current(
        options.pool,
        c.boardId,
        elements.map((e) => e.id),
      );
      send(c, refusedAck(clientOpId, elements, "rate_limited", state));
      return;
    }
    if (c.mode === "edit" && c.userId !== null) {
      const userId = c.userId;
      const result = await onBoard(c.boardId, async () => {
        const applied = await applyOps(options.pool, c.boardId, userId, clientOpId, elements);
        if (applied.kind === "applied") {
          // Deltas go out before the ack, in commit order (the board chain).
          if (applied.written.elements.length > 0) {
            const delta: ServerMessage = { type: "delta", ...applied.written };
            for (const peer of rooms.get(c.boardId)?.connections ?? [])
              if (peer !== c && peer.ready) send(peer, delta);
          }
          send(c, applied.ack);
        }
        return applied;
      });
      if (result.kind === "applied") return;
      if (!applyMode(c, result.mode)) return;
    }
    log("read_only_ops_dropped", {
      boardId: c.boardId,
      connectionId: c.id,
      userId: c.userId,
      elements: elements.length,
    });
    const state = await current(
      options.pool,
      c.boardId,
      elements.map((e) => e.id),
    );
    send(c, refusedAck(clientOpId, elements, "read_only", state));
  }

  async function handleMessage(c: Connection, data: RawData, isBinary: boolean) {
    if (c.closing) return;
    if (isBinary) {
      close(c, CLOSE.badRequest, "binary_frame");
      return;
    }
    const buffer = Array.isArray(data) ? Buffer.concat(data) : Buffer.from(data as Buffer);
    if (buffer.length > LIMITS.maxMessageBytes) {
      close(c, CLOSE.tooLarge, "frame_too_large");
      return;
    }
    const parsed = parseClientMessage(buffer.toString("utf8"));
    if (!parsed.ok) {
      close(c, parsed.close, "invalid_frame");
      return;
    }
    const message = parsed.message;
    switch (message.type) {
      case "ping":
        send(c, { type: "pong" });
        return;
      case "hello": {
        await onBoard(c.boardId, async () => {
          const result = await snapshot(options.pool, c.boardId, message.lastSeq);
          if (c.mode === null || c.closing) return;
          send(c, {
            type: "snapshot",
            protocol: PROTOCOL_VERSION,
            boardId: c.boardId,
            surface: c.surface,
            mode: c.mode,
            ...result,
          });
          c.ready = true;
        });
        schedulePresence(c.boardId);
        return;
      }
      case "ops":
        if (!c.ready) {
          close(c, CLOSE.badRequest, "hello_required");
          return;
        }
        await handleOps(c, message);
        return;
      case "presence":
        if (!c.ready) return;
        c.presence = {
          connectionId: c.id,
          userId: c.userId,
          pointer: message.pointer,
          selection: message.selection,
          tool: message.tool,
        };
        schedulePresence(c.boardId);
        return;
    }
  }

  function accept(ws: WebSocket, req: IncomingMessage, rawBoardId: string) {
    const who = identity.identify(req);
    let boardId = "";
    try {
      boardId = decodeURIComponent(rawBoardId);
    } catch {
      // An undecodable id never matches a board.
    }
    const c: Connection = {
      id: randomUUID(),
      ws,
      boardId,
      userId: who.kind === "human" ? who.userId : null,
      surface: "human",
      mode: null,
      ready: false,
      closing: false,
      alive: true,
      presence: null,
      chain: Promise.resolve(),
      checking: false,
      ops: new Bucket(opsRate),
      messages: new Bucket(messageRate),
    };
    const refuse = (code: number, reason: string) => {
      log("connection_refused", { boardId, reason, code });
      close(c, code, reason);
    };
    ws.on("error", noop);
    ws.on("pong", () => {
      c.alive = true;
    });
    ws.on("close", () => {
      c.closing = true;
      all.delete(c);
      const r = rooms.get(c.boardId);
      if (r) {
        r.connections.delete(c);
        if (r.connections.size === 0) {
          if (r.presenceTimer) clearTimeout(r.presenceTimer);
          // Keep the room while its chain may still run; a later room() call recreates it.
          void r.chain.then(() => {
            if (r.connections.size === 0 && rooms.get(c.boardId) === r) rooms.delete(c.boardId);
          });
        } else if (c.presence) schedulePresence(c.boardId);
      }
    });
    // Agents (bearer tokens) never get a socket; they write AI boards over HTTP/MCP.
    const refused =
      req.headers.authorization !== undefined
        ? ([CLOSE.forbidden, "agent"] as const)
        : !identity.sameOrigin(req, true)
          ? ([CLOSE.forbidden, "origin"] as const)
          : who.kind === "invalid"
            ? ([CLOSE.unauthenticated, "session"] as const)
            : null;
    if (refused) {
      refuse(refused[0], refused[1]);
      return;
    }

    all.add(c);
    const timer = setTimeout(() => {
      if (!c.ready) close(c, CLOSE.helloTimeout, "hello_timeout");
    }, helloTimeoutMs);
    ws.once("close", () => {
      clearTimeout(timer);
    });
    ws.on("message", (data, isBinary) => {
      if (c.closing) return;
      if (!c.messages.take()) {
        close(c, CLOSE.rateLimited, "rate_limited");
        return;
      }
      enqueue(c, () => handleMessage(c, data, isBinary));
    });
    // Runs first in the chain: messages that arrive meanwhile wait for the decision.
    enqueue(c, async () => {
      const access = await boardAccess(options.pool, boardId, c.userId);
      if (!access?.mode) {
        refuse(c.userId === null ? CLOSE.unauthenticated : CLOSE.boardNotFound, "no_access");
        return;
      }
      c.surface = access.surface;
      c.mode = access.mode;
      if (c.closing) return;
      room(boardId).connections.add(c);
    });
  }

  const permissionTimer = setInterval(() => {
    for (const c of all) {
      if (c.mode === null || c.closing || c.checking) continue;
      c.checking = true;
      enqueue(c, async () => {
        try {
          const access = await boardAccess(options.pool, c.boardId, c.userId);
          if (!c.closing) applyMode(c, access?.mode ?? null);
        } finally {
          c.checking = false;
        }
      });
    }
  }, options.permissionPollMs ?? 2000);
  permissionTimer.unref();

  const heartbeatTimer = setInterval(() => {
    for (const c of all) {
      if (!c.alive) {
        c.ws.terminate();
        continue;
      }
      c.alive = false;
      c.ws.ping();
    }
  }, options.heartbeatMs ?? 30000);
  heartbeatTimer.unref();

  const handleRequest = createHttpHandler({ pool: options.pool, ...identity });

  return {
    handleUpgrade(req, socket, head) {
      const path = (req.url ?? "/").split("?")[0] ?? "/";
      if (!path.startsWith(WS_PATH_PREFIX)) return false;
      const boardId = path.slice(WS_PATH_PREFIX.length);
      wss.handleUpgrade(req, socket, head, (ws) => {
        accept(ws, req, boardId);
      });
      return true;
    },
    handleRequest,
    close() {
      clearInterval(permissionTimer);
      clearInterval(heartbeatTimer);
      for (const r of rooms.values()) if (r.presenceTimer) clearTimeout(r.presenceTimer);
      for (const client of wss.clients) client.close(1001, "server_shutdown");
      const clients = [...wss.clients];
      setTimeout(() => {
        for (const client of clients) client.terminate();
      }, 1000).unref();
      wss.close();
    },
  };
}
