import { randomBytes } from "node:crypto";
import type { IncomingMessage, Server } from "node:http";
import type { Duplex } from "node:stream";
import { WebSocket, WebSocketServer, type RawData } from "ws";
import type {
  ActorRef,
  Board,
  ClientMessage,
  Principal,
  PresenceUser,
  ServerMessage,
} from "../shared/types";
import { authenticate, principalLabel } from "./auth";
import { actorFor, applyHumanElements, elementsSince, metaOf } from "./boards";
import { HttpError } from "./errors";
import { can } from "./policy";
import type { BoardChange, Store } from "./store";

const PALETTE = [
  "#e03131",
  "#2f9e44",
  "#1971c2",
  "#f08c00",
  "#9c36b5",
  "#0c8599",
  "#c2255c",
  "#5c940d",
];

interface Conn {
  id: string;
  ws: WebSocket;
  boardId: string;
  principal: Principal;
  name: string;
  color: string;
  kind: PresenceUser["kind"];
  userId: string | null;
  readOnly: boolean;
}

export interface SyncOptions {
  /** Extra loopback ports allowed as browser Origin for cookie auth (for example the Vite dev port). */
  allowedOriginPorts?: number[];
  /** How often to re-check each connection's access (ms). Default 5000. */
  permissionCheckMs?: number;
}

export interface Sync {
  wss: WebSocketServer;
  close(): void;
  connectionCount(boardId?: string): number;
}

function hashColor(s: string): string {
  let h = 0;
  for (const ch of s) h = (h * 31 + ch.charCodeAt(0)) >>> 0;
  return PALETTE[h % PALETTE.length] ?? "#1971c2";
}

export function originAllowed(req: IncomingMessage, extraPorts: number[]): boolean {
  const origin = req.headers.origin;
  if (!origin) return false;
  let url: URL;
  try {
    url = new URL(origin);
  } catch {
    return false;
  }
  if (url.host === req.headers.host) return true;
  const loopback = url.hostname === "127.0.0.1" || url.hostname === "localhost";
  return loopback && extraPorts.includes(Number(url.port));
}

function reject(socket: Duplex, status: number, message: string): void {
  socket.write(
    `HTTP/1.1 ${String(status)} ${message}\r\nConnection: close\r\nContent-Length: 0\r\n\r\n`,
  );
  socket.destroy();
}

export function attachSync(server: Server, store: Store, options: SyncOptions = {}): Sync {
  const wss = new WebSocketServer({ noServer: true, maxPayload: 8 * 1024 * 1024 });
  const rooms = new Map<string, Set<Conn>>();
  const extraPorts = options.allowedOriginPorts ?? [5173];

  const send = (conn: Conn, msg: ServerMessage): void => {
    if (conn.ws.readyState === WebSocket.OPEN) conn.ws.send(JSON.stringify(msg));
  };
  const presenceOf = (c: Conn): PresenceUser => ({
    connId: c.id,
    userId: c.userId,
    name: c.name,
    color: c.color,
    kind: c.kind,
  });
  const broadcastPresence = (boardId: string): void => {
    const room = rooms.get(boardId);
    if (!room) return;
    const users = [...room].map(presenceOf);
    for (const c of room) send(c, { type: "presence", users });
  };

  const unsubscribe = store.onBoardChange((change: BoardChange) => {
    const room = rooms.get(change.boardId);
    if (!room) return;
    const meta: Record<string, ReturnType<typeof metaOf>> = {};
    for (const s of change.elements) meta[s.data.id] = metaOf(s);
    const seq = store.boardSeq(change.boardId);
    for (const c of room) {
      if (c.id === change.originConnId) continue;
      send(c, {
        type: "delta",
        elements: change.elements.map((s) => s.data),
        meta,
        seq,
        by: change.by,
      });
    }
  });

  const readOnlyFor = (board: Board, principal: Principal): boolean =>
    principal.kind === "agent" ||
    !can(store, principal, "board.write", {
      projectId: board.projectId,
      surface: board.surface,
      archived: board.archived,
    }).allow;

  /** Re-evaluate access for one connection; closes it if read access is lost, pushes `permissions` on change. */
  const recheck = (conn: Conn, board: Board): boolean => {
    if (!can(store, conn.principal, "board.read", { projectId: board.projectId }).allow) {
      conn.ws.close(4403, "access lost");
      return false;
    }
    const ro = readOnlyFor(board, conn.principal);
    if (ro !== conn.readOnly) {
      conn.readOnly = ro;
      send(conn, { type: "permissions", readOnly: ro });
    }
    return true;
  };
  const checkTimer = setInterval(() => {
    for (const room of rooms.values()) {
      for (const c of room) {
        const board = store.getBoard(c.boardId);
        if (board) recheck(c, board);
      }
    }
  }, options.permissionCheckMs ?? 5000);
  checkTimer.unref();

  server.on("upgrade", (req: IncomingMessage, socket: Duplex, head: Buffer) => {
    const url = new URL(req.url ?? "/", "http://localhost");
    const match = /^\/ws\/boards\/([^/]+)$/.exec(url.pathname);
    if (!match?.[1]) return; // not ours: leave for other upgrade handlers (for example Vite HMR)
    const boardId = decodeURIComponent(match[1]);

    let principal: Principal;
    try {
      const auth = authenticate(store, req.headers, url.searchParams.get("token"));
      principal = auth.principal;
      // Cookie-authenticated (browser) connections must come from an allowed Origin.
      if (!auth.viaBearer && principal.kind === "human" && !originAllowed(req, extraPorts)) {
        reject(socket, 403, "Forbidden");
        return;
      }
      if (
        !auth.viaBearer &&
        principal.kind === "anonymous" &&
        req.headers.origin &&
        !originAllowed(req, extraPorts)
      ) {
        // Anonymous browser from a foreign origin may still read public data, but be strict anyway.
        reject(socket, 403, "Forbidden");
        return;
      }
    } catch (e) {
      reject(socket, e instanceof HttpError ? e.status : 401, "Unauthorized");
      return;
    }

    const board = store.getBoard(boardId);
    if (!board || !can(store, principal, "board.read", { projectId: board.projectId }).allow) {
      reject(socket, 404, "Not Found");
      return;
    }

    wss.handleUpgrade(req, socket, head, (ws) => {
      const id = randomBytes(4).toString("hex");
      const user = principal.kind === "human" ? store.getUser(principal.userId) : undefined;
      const name =
        principal.kind === "anonymous"
          ? `Anonymous ${id.slice(0, 3)}`
          : principalLabel(store, principal);
      const conn: Conn = {
        id,
        ws,
        boardId,
        principal,
        name,
        color: user?.color ?? hashColor(name + id),
        kind:
          principal.kind === "human" ? "human" : principal.kind === "agent" ? "agent" : "anonymous",
        userId: principal.kind === "anonymous" ? null : principal.userId,
        readOnly: readOnlyFor(board, principal),
      };
      let room = rooms.get(boardId);
      if (!room) {
        room = new Set();
        rooms.set(boardId, room);
      }
      room.add(conn);
      broadcastPresence(boardId);

      ws.on("message", (raw: RawData) => {
        handle(conn, board, raw);
      });
      ws.on("close", () => {
        room.delete(conn);
        if (room.size === 0) rooms.delete(boardId);
        else broadcastPresence(boardId);
      });
      ws.on("error", () => {
        ws.terminate();
      });
    });
  });

  function handle(conn: Conn, board: Board, raw: RawData): void {
    let msg: ClientMessage;
    try {
      msg = JSON.parse(rawToString(raw)) as ClientMessage;
    } catch {
      send(conn, { type: "error", code: "BAD_MESSAGE", message: "Invalid JSON." });
      return;
    }
    // Re-check on EVERY message so revocation / role changes apply immediately.
    if (!recheck(conn, board)) return;
    const readOnly = conn.readOnly;

    switch (msg.type) {
      case "hello": {
        const last = typeof msg.lastSeq === "number" ? msg.lastSeq : 0;
        const current = store.boardSeq(conn.boardId);
        if (last > 0 && last <= current) {
          const { elements, meta } = elementsSince(store, conn.boardId, last, true);
          const by: ActorRef = { kind: "human", id: "server", name: "server" };
          // Resume reply: a delta that also carries readOnly + you (only on this reply).
          send(conn, {
            type: "delta",
            elements,
            meta,
            seq: current,
            by,
            readOnly,
            you: presenceOf(conn),
          });
          return;
        }
        const { elements, meta } = elementsSince(store, conn.boardId, 0, false);
        send(conn, {
          type: "snapshot",
          elements,
          meta,
          seq: current,
          readOnly,
          you: presenceOf(conn),
        });
        return;
      }
      case "ops": {
        if (readOnly) {
          store.log("ws.ops.dropped", {
            boardId: conn.boardId,
            principal: conn.principal,
            count: msg.elements.length,
          });
          send(conn, {
            type: "error",
            code: "READ_ONLY",
            message: "You have read-only access to this board.",
          });
          return;
        }
        if (!Array.isArray(msg.elements)) {
          send(conn, { type: "error", code: "BAD_MESSAGE", message: "elements must be an array." });
          return;
        }
        const result = applyHumanElements(
          store,
          conn.boardId,
          conn.principal,
          msg.elements,
          conn.id,
        );
        if (result.rejected.length > 0) {
          // Let the sender converge on the server's winning versions.
          const meta: Record<string, ReturnType<typeof metaOf>> = {};
          for (const s of result.rejected) meta[s.data.id] = metaOf(s);
          send(conn, {
            type: "delta",
            elements: result.rejected.map((s) => s.data),
            meta,
            seq: result.seq,
            by: actorFor(store, conn.principal),
          });
        }
        return;
      }
      case "cursor": {
        if (typeof msg.x !== "number" || typeof msg.y !== "number") return;
        const room = rooms.get(conn.boardId);
        if (!room) return;
        for (const c of room) {
          if (c !== conn)
            send(c, {
              type: "cursor",
              connId: conn.id,
              name: conn.name,
              color: conn.color,
              x: msg.x,
              y: msg.y,
            });
        }
        return;
      }
      default:
        send(conn, { type: "error", code: "BAD_MESSAGE", message: "Unknown message type." });
    }
  }

  return {
    wss,
    close() {
      unsubscribe();
      clearInterval(checkTimer);
      for (const room of rooms.values()) for (const c of room) c.ws.terminate();
      wss.close();
    },
    connectionCount(boardId) {
      if (boardId) return rooms.get(boardId)?.size ?? 0;
      let n = 0;
      for (const r of rooms.values()) n += r.size;
      return n;
    },
  };
}

function rawToString(raw: RawData): string {
  if (typeof raw === "string") return raw;
  if (Buffer.isBuffer(raw)) return raw.toString("utf8");
  if (Array.isArray(raw)) return Buffer.concat(raw).toString("utf8");
  return Buffer.from(raw).toString("utf8");
}

// actorFor is re-exported for tests/mcp convenience.
export { actorFor };
