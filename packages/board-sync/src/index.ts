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
import {
  applyOps,
  boardAccess,
  changesSince,
  current,
  currentSeq,
  refusedAck,
  snapshot,
  type ElementSet,
} from "./store.js";

export { modeFor } from "./store.js";
export {
  AgentBoardService,
  agentBoardOpSchema,
  agentBoardOpsSchema,
  boardReadSchema,
  createAiBoardSchema,
  snapshotSchema,
  type AgentBoardOp,
} from "./agent.js";

/**
 * Board sync server (T4): WebSocket relay over Postgres element rows plus the board HTTP
 * routes. Protocol and limits: packages/board-protocol. Agents never get a socket.
 *
 * Defaults (documented, override per deployment or test):
 * - permission: every hello and every ops batch re-reads the caller's membership (an edit
 *   batch inside its write transaction), whatever the cached mode; revocation closes with
 *   CLOSE.forbidden and sends no ack or snapshot, a role change sends `perm`. Idle sockets
 *   are also polled every `permissionPollMs` (2 s), which closes expired sessions with
 *   CLOSE.unauthenticated.
 * - ops rate: token bucket, `opsRate` 30 batches/s, burst 60; over the limit a batch is
 *   answered without a database read by an ack rejecting every element as `rate_limited`
 *   (`current: null`, nothing written).
 * - message rate: `messageRate` 120 frames/s, burst 240, of any type; over it the socket is
 *   closed with CLOSE.rateLimited. At most `maxPendingTasks` (32) frames may wait per socket;
 *   more close it with CLOSE.rateLimited ("queue_full").
 * - slow consumers: a socket whose unsent buffer exceeds `maxBufferedBytes` (8 MiB) is
 *   closed with 1013 and resyncs by lastSeq on reconnect.
 * - one hello per connection; a second closes with CLOSE.badRequest.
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
  maxPendingTasks?: number;
  maxBufferedBytes?: number;
  /** Structured events (dropped read-only ops, refused connections, internal errors). */
  log?: (event: string, fields: Record<string, unknown>) => void;
}

export interface BoardSync {
  /** Returns false when the request is not for a board socket path. */
  handleUpgrade(req: IncomingMessage, socket: Duplex, head: Buffer): boolean;
  /** Board HTTP routes; returns false when the path is not one of them. */
  handleRequest(req: IncomingMessage, res: ServerResponse): Promise<boolean>;
  /**
   * Fans out rows written outside a socket (agent writes, T7): every row with a seq above
   * the board's last broadcast goes to its open sockets as one delta. A board without open
   * sockets is a no-op. Never rejects; failures are logged.
   */
  notifyChanged(boardId: string): Promise<void>;
  /** Closes every socket (1001), stops timers and waits for in-flight board work. */
  close(): Promise<void>;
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

interface Room {
  boardId: string;
  connections: Set<Connection>;
  /** Serializes snapshots, writes and fan-out per board so deltas follow commit order. */
  chain: Promise<void>;
  /** Highest seq fanned out to this room's sockets; null until read from the database. */
  lastBroadcastSeq: number | null;
  presenceTimer: NodeJS.Timeout | null;
}

interface Connection {
  id: string;
  ws: WebSocket;
  boardId: string;
  userId: string | null;
  /** Session expiry (ms since the epoch); null for anonymous readers. */
  expiresAt: number | null;
  surface: Surface;
  mode: Mode | null;
  room: Room | null;
  helloed: boolean;
  /** True once the hello snapshot was sent; deltas and presence go to ready sockets only. */
  ready: boolean;
  closing: boolean;
  alive: boolean;
  presence: PresencePeer | null;
  /** Serializes this socket's message handling. */
  chain: Promise<void>;
  pending: number;
  checking: boolean;
  ops: Bucket;
  messages: Bucket;
}

const noop = () => undefined;
const SLOW_CONSUMER = 1013;

export function createBoardSync(options: BoardSyncOptions): BoardSync {
  const allowedOrigins = options.allowedOrigins ?? [];
  const now = options.now ?? (() => new Date());
  const helloTimeoutMs = options.helloTimeoutMs ?? LIMITS.helloTimeoutMs;
  const presenceIntervalMs = options.presenceIntervalMs ?? 50;
  const opsRate = options.opsRate ?? { perSecond: 30, burst: 60 };
  const messageRate = options.messageRate ?? { perSecond: 120, burst: 240 };
  const maxPendingTasks = options.maxPendingTasks ?? 32;
  const maxBufferedBytes = options.maxBufferedBytes ?? 8 * 1024 * 1024;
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
  // ws payload cap is only a backstop.
  const wss = new WebSocketServer({
    noServer: true,
    maxPayload: LIMITS.maxMessageBytes * 4,
    perMessageDeflate: false,
  });
  const rooms = new Map<string, Room>();
  const all = new Set<Connection>();
  let shuttingDown = false;

  const close = (c: Connection, code: number, reason: string) => {
    if (c.closing) return;
    c.closing = true;
    c.ws.close(code, reason);
  };
  const send = (c: Connection, message: ServerMessage) => {
    if (c.ws.readyState !== WebSocket.OPEN || c.closing) return;
    if (c.ws.bufferedAmount > maxBufferedBytes) {
      log("slow_consumer", { boardId: c.boardId, connectionId: c.id });
      close(c, SLOW_CONSUMER, "slow_consumer");
      return;
    }
    c.ws.send(encode(message));
  };
  const enqueue = (c: Connection, task: () => Promise<void>) => {
    if (c.pending >= maxPendingTasks) {
      close(c, CLOSE.rateLimited, "queue_full");
      return;
    }
    c.pending += 1;
    c.chain = c.chain
      .then(task)
      .catch((error: unknown) => {
        log("internal_error", {
          boardId: c.boardId,
          connectionId: c.id,
          message: error instanceof Error ? error.message : String(error),
        });
        close(c, 1011, "internal_error");
      })
      .finally(() => {
        c.pending -= 1;
      });
  };

  /** Drops a room once it has no sockets and no queued work. */
  const cleanup = (r: Room) => {
    if (r.connections.size > 0 || rooms.get(r.boardId) !== r) return;
    if (r.presenceTimer) clearTimeout(r.presenceTimer);
    rooms.delete(r.boardId);
  };
  /** Runs `task` in the board's serial chain and resolves with its result. */
  const onBoard = <T>(r: Room, task: () => Promise<T>): Promise<T> => {
    const result = r.chain.then(task);
    const next: Promise<void> = result.then(noop, noop).then(() => {
      if (r.chain === next) cleanup(r);
    });
    r.chain = next;
    return result;
  };
  /** Board-chain only: initializes the broadcast cursor before the room's first write. */
  const ensureSeq = async (r: Room): Promise<number> => {
    r.lastBroadcastSeq ??= await currentSeq(options.pool, r.boardId);
    return r.lastBroadcastSeq;
  };
  /**
   * Board-chain only: sends every row above the broadcast cursor to the room's ready
   * sockets as one delta and advances the cursor. `writer` (the batch author) is not sent
   * the rows its own batch wrote; those travel in its ack.
   */
  const fanOut = async (
    r: Room,
    writer: { c: Connection; written: Map<string, number> } | null,
  ) => {
    const since = await ensureSeq(r);
    const changes: ElementSet = await changesSince(options.pool, r.boardId, since);
    r.lastBroadcastSeq = Math.max(since, changes.seq);
    if (changes.elements.length === 0) return;
    const delta: ServerMessage = { type: "delta", ...changes };
    for (const peer of r.connections) {
      if (!peer.ready || peer === writer?.c) continue;
      send(peer, delta);
    }
    if (!writer) return;
    const others = changes.elements.filter(
      (e) => writer.written.get(e.id) !== changes.meta[e.id]?.seq,
    );
    if (others.length === 0) return;
    const meta = Object.create(null) as ElementSet["meta"];
    for (const e of others) {
      const m = changes.meta[e.id];
      if (m) meta[e.id] = m;
    }
    send(writer.c, { type: "delta", seq: changes.seq, elements: others, meta });
  };

  const schedulePresence = (r: Room) => {
    if (r.presenceTimer || rooms.get(r.boardId) !== r) return;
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
  const applyMode = (c: Connection, mode: Mode | null): boolean => {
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
  const sessionExpired = (c: Connection): boolean => {
    if (c.expiresAt === null || now().getTime() < c.expiresAt) return false;
    close(c, CLOSE.unauthenticated, "session_expired");
    return true;
  };
  /** Re-reads membership; false when the socket was closed (revoked or expired). */
  const recheck = async (c: Connection): Promise<boolean> => {
    if (sessionExpired(c)) return false;
    const access = await boardAccess(options.pool, c.boardId, c.userId);
    if (c.closing) return false;
    return applyMode(c, access?.mode ?? null);
  };

  async function handleOps(
    c: Connection,
    r: Room,
    message: Extract<ClientMessage, { type: "ops" }>,
  ) {
    const { clientOpId, elements } = message;
    if (!c.ops.take()) {
      // No database work for a client over its rate; still ordered behind earlier deltas.
      await onBoard(r, async () => {
        send(c, refusedAck(clientOpId, elements, "rate_limited", { seq: await ensureSeq(r) }));
      });
      return;
    }
    await onBoard(r, async () => {
      if (c.closing || sessionExpired(c)) return;
      // Read-mode sockets re-check too: a promotion takes effect, a removal closes.
      if (c.mode !== "edit" && !(await recheck(c))) return;
      if (c.mode === "edit" && c.userId !== null) {
        await ensureSeq(r);
        const applied = await applyOps(options.pool, c.boardId, c.userId, clientOpId, elements);
        if (applied.kind === "applied") {
          // Deltas (in commit order) go out before the ack.
          await fanOut(r, { c, written: applied.written });
          send(c, applied.ack);
          return;
        }
        if (!applyMode(c, applied.mode)) return;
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
      // The ack seq never runs ahead of the deltas this socket was sent.
      send(
        c,
        refusedAck(clientOpId, elements, "read_only", {
          seq: await ensureSeq(r),
          byId: state.byId,
        }),
      );
    });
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
    const r = c.room;
    if (message.type === "ping") {
      send(c, { type: "pong" });
      return;
    }
    if (!r) return; // closing: the access check refused this socket
    switch (message.type) {
      case "hello": {
        if (c.helloed) {
          close(c, CLOSE.badRequest, "duplicate_hello");
          return;
        }
        c.helloed = true;
        await onBoard(r, async () => {
          if (c.closing || !(await recheck(c)) || c.mode === null) return;
          await ensureSeq(r);
          const result = await snapshot(options.pool, c.boardId, message.lastSeq);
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
        if (c.ready) schedulePresence(r);
        return;
      }
      case "ops":
        if (!c.ready) {
          close(c, CLOSE.badRequest, "hello_required");
          return;
        }
        await handleOps(c, r, message);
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
        schedulePresence(r);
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
      expiresAt: who.kind === "human" ? who.expiresAt : null,
      surface: "human",
      mode: null,
      room: null,
      helloed: false,
      ready: false,
      closing: false,
      alive: true,
      presence: null,
      chain: Promise.resolve(),
      pending: 0,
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
      const r = c.room;
      if (!r) return;
      r.connections.delete(c);
      if (r.connections.size === 0) {
        const tail = r.chain;
        void tail.then(() => {
          if (r.chain === tail) cleanup(r);
        });
      } else if (c.presence) schedulePresence(r);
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
      if (c.closing) return;
      c.surface = access.surface;
      c.mode = access.mode;
      let r = rooms.get(boardId);
      if (!r) {
        r = {
          boardId,
          connections: new Set(),
          chain: Promise.resolve(),
          lastBroadcastSeq: null,
          presenceTimer: null,
        };
        rooms.set(boardId, r);
      }
      r.connections.add(c);
      c.room = r;
    });
  }

  const permissionTimer = setInterval(() => {
    for (const c of all) {
      if (c.closing || sessionExpired(c)) continue;
      if (c.mode === null || c.checking) continue;
      c.checking = true;
      enqueue(c, async () => {
        try {
          if (!c.closing) await recheck(c);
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
      if (shuttingDown) {
        socket.destroy();
        return true;
      }
      const boardId = path.slice(WS_PATH_PREFIX.length);
      wss.handleUpgrade(req, socket, head, (ws) => {
        accept(ws, req, boardId);
      });
      return true;
    },
    handleRequest,
    async notifyChanged(boardId) {
      const r = rooms.get(boardId);
      if (!r || shuttingDown) return;
      try {
        await onBoard(r, () => fanOut(r, null));
      } catch (error) {
        log("notify_failed", {
          boardId,
          message: error instanceof Error ? error.message : String(error),
        });
      }
    },
    async close() {
      shuttingDown = true;
      clearInterval(permissionTimer);
      clearInterval(heartbeatTimer);
      for (const r of rooms.values()) if (r.presenceTimer) clearTimeout(r.presenceTimer);
      const clients = [...wss.clients];
      for (const client of clients) client.close(1001, "server_shutdown");
      const terminate = setTimeout(() => {
        for (const client of clients) client.terminate();
      }, 1000);
      terminate.unref();
      await Promise.all([
        ...[...rooms.values()].map((r) => r.chain),
        ...[...all].map((c) => c.chain),
      ]);
      wss.close();
    },
  };
}
