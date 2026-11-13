import { createHash, randomBytes } from "node:crypto";
import http, { type IncomingMessage, type ServerResponse } from "node:http";
import type { AddressInfo } from "node:net";
import type { Duplex } from "node:stream";
import { WebSocketServer, type WebSocket } from "ws";
import {
  CLOSE,
  decideAccept,
  encode,
  FILE_MIME_TYPES,
  LIMITS,
  parseClientMessage,
  PROTOCOL_VERSION,
  type BoardList,
  type BoardSummary,
  type ElementMeta,
  type FileUploadResult,
  type Mode,
  type PresencePeer,
  type ServerMessage,
  type Surface,
  type WireElement,
} from "@cboard/board-protocol";

/**
 * A small in-memory stand-in for the T4 sync server and board HTTP routes, built only from the
 * shared contract in packages/board-protocol. It is NOT the real server: no database, no Cedar,
 * no CSRF beyond a header check. Identity is a `fake_user` cookie set by the test. The real
 * end-to-end run happens at integration against packages/board-sync.
 *
 * Implemented: snapshot (full or seq > lastSeq), one ack per ops batch using decideAccept,
 * delta broadcast to other sockets, read-only connections' ops rejected and recorded, perm push,
 * presence relay, close codes, board list per caller, file PUT/GET with hash/type/size checks.
 */
export interface FakeBoard {
  id: string;
  projectId: string;
  surface: Surface;
  name: string;
  sourceBoardIds: string[] | null;
}

interface Stored {
  element: WireElement;
  seq: number;
  lastEditorKind: "human" | "agent";
  authorKind: "human" | "agent";
}

interface Connection {
  id: string;
  user: string | null;
  boardId: string;
  socket: WebSocket;
  mode: Mode;
  presence: Omit<PresencePeer, "connectionId" | "userId">;
}

export interface OpsRecord {
  user: string | null;
  boardId: string;
  connectionId: string;
  clientOpId: string;
  elements: number;
  receivedAt: number;
}

export interface FakeServer {
  readonly origin: string;
  readonly port: number;
  /** Role per user and project; users not listed have no access (anonymous reads public). */
  setRole(user: string, projectId: string, role: Mode | null): void;
  /** Pushes `perm` to open sockets of that user on that board (or closes when null). */
  setBoardMode(user: string, boardId: string, mode: Mode | null): void;
  seed(boardId: string, elements: WireElement[], authorKind?: "human" | "agent"): void;
  /** Stores elements as an agent write and broadcasts them as a delta (like an MCP write). */
  inject(boardId: string, elements: WireElement[]): void;
  /** Applies a user's ops but withholds the acks (to exercise resend after reconnect). */
  withholdAcks(user: string, on: boolean): void;
  /** Rejects the next N elements of a user's ops as rate_limited (current: null). */
  rateLimitNext(user: string, elements: number): void;
  /**
   * Answers a user's next ops batch as stale (not stored): after delayMs, or when delayMs is
   * negative, only once releaseStale(user) is called.
   */
  staleNext(user: string, delayMs: number): void;
  releaseStale(user: string): void;
  /** Total hello messages received (one per connection expected). */
  hellos(): number;
  /** Refuses (destroys) socket upgrades of a user while on. */
  block(user: string, on: boolean): void;
  /** Drops a user's open sockets without a close frame. */
  disconnect(user: string): void;
  elements(boardId: string): WireElement[];
  ops(): OpsRecord[];
  uploads(): { boardId: string; sha256: string; mime: string; bytes: number; user: string }[];
  connections(boardId: string): { user: string | null; mode: Mode }[];
  close(): Promise<void>;
}

const send = (socket: WebSocket, message: ServerMessage) => {
  if (socket.readyState === socket.OPEN) socket.send(encode(message));
};

function cookieUser(req: IncomingMessage): string | null {
  const header = req.headers.cookie ?? "";
  for (const part of header.split(";")) {
    const [name, ...rest] = part.trim().split("=");
    if (name === "fake_user") return decodeURIComponent(rest.join("="));
  }
  return null;
}

function json(res: ServerResponse, status: number, body: unknown): true {
  res.writeHead(status, { "content-type": "application/json" });
  res.end(JSON.stringify(body));
  return true;
}

export async function startFakeBoardServer(options: {
  boards: FakeBoard[];
  publicProjects?: string[];
  projectTitles?: Record<string, string>;
  /** Allowed browser origins for sockets and mutating requests (the web app's origin). */
  allowedOrigins: () => string[];
}): Promise<FakeServer> {
  const boards = new Map(options.boards.map((b) => [b.id, b]));
  const publicProjects = new Set(options.publicProjects ?? []);
  const roles = new Map<string, Mode>(); // `${user}|${projectId}`
  const boardOverrides = new Map<string, Mode | null>(); // `${user}|${boardId}`
  const state = new Map<string, { seq: number; rows: Map<string, Stored> }>();
  const files = new Map<string, { mime: string; bytes: Buffer }>(); // `${boardId}|${sha}`
  const opsLog: OpsRecord[] = [];
  const uploadLog: {
    boardId: string;
    sha256: string;
    mime: string;
    bytes: number;
    user: string;
  }[] = [];
  const connections = new Set<Connection>();
  const csrf = new Map<string, string>();
  const withheld = new Set<string>();
  const rateLimited = new Map<string, number>();
  const staleNext = new Map<string, number>();
  const staleRelease = new Map<string, () => void>();
  let helloCount = 0;
  const blocked = new Set<string>();

  const board = (id: string) => {
    let entry = state.get(id);
    if (!entry) {
      entry = { seq: 0, rows: new Map() };
      state.set(id, entry);
    }
    return entry;
  };

  const modeFor = (user: string | null, b: FakeBoard): Mode | null => {
    if (user !== null) {
      const override = boardOverrides.get(`${user}|${b.id}`);
      if (override !== undefined) return override;
      const role = roles.get(`${user}|${b.projectId}`);
      if (role) return role;
    }
    return publicProjects.has(b.projectId) ? "read" : null;
  };

  const metaOf = (rows: Iterable<Stored>) => {
    const meta: Record<string, ElementMeta> = {};
    for (const row of rows)
      meta[row.element.id] = {
        authorKind: row.authorKind,
        lastEditorKind: row.lastEditorKind,
        seq: row.seq,
      };
    return meta;
  };

  const peersFor = (boardId: string, except: Connection | null): PresencePeer[] =>
    [...connections]
      .filter((c) => c.boardId === boardId && c !== except)
      .map((c) => ({ connectionId: c.id, userId: c.user, ...c.presence }));

  const broadcastPresence = (boardId: string) => {
    for (const c of connections)
      if (c.boardId === boardId) send(c.socket, { type: "presence", peers: peersFor(boardId, c) });
  };

  const originOk = (req: IncomingMessage) =>
    req.headers.origin === undefined || options.allowedOrigins().includes(req.headers.origin);

  const server = http.createServer((req, res) => {
    void handleHttp(req, res).catch((error: unknown) => {
      json(res, 500, { error: String(error) });
    });
  });

  async function readBody(req: IncomingMessage, limit: number): Promise<Buffer | null> {
    const chunks: Buffer[] = [];
    let size = 0;
    for await (const chunk of req as AsyncIterable<Buffer>) {
      size += chunk.length;
      if (size > limit) return null;
      chunks.push(chunk);
    }
    return Buffer.concat(chunks);
  }

  async function handleHttp(req: IncomingMessage, res: ServerResponse) {
    const url = new URL(req.url ?? "/", "http://fake");
    const user = cookieUser(req);
    if (url.pathname === "/v1/session") {
      if (!user) return json(res, 401, { error: "no session" });
      let token = csrf.get(user);
      if (!token) {
        token = randomBytes(16).toString("hex");
        csrf.set(user, token);
      }
      return json(res, 200, { principal_id: user, csrf_token: token });
    }
    if (url.pathname === "/v1/graph/projects") {
      const ids = new Set([...boards.values()].map((b) => b.projectId));
      return json(res, 200, {
        projects: [...ids].map((id) => ({
          id,
          title: options.projectTitles?.[id] ?? id,
          visibility: publicProjects.has(id) ? "public" : "private",
          readContext: false,
          owner_id: "",
          archived: false,
        })),
      });
    }
    const list = /^\/v1\/projects\/([^/]+)\/boards$/.exec(url.pathname);
    if (list && req.method === "GET") {
      const projectId = decodeURIComponent(list[1] ?? "");
      const visible: BoardSummary[] = [];
      for (const b of boards.values()) {
        if (b.projectId !== projectId) continue;
        const mode = modeFor(user, b);
        if (mode)
          visible.push({
            id: b.id,
            projectId,
            surface: b.surface,
            name: b.name,
            sourceBoardIds: b.sourceBoardIds,
            mode,
          });
      }
      if (visible.length === 0) return json(res, user ? 404 : 401, { error: "not found" });
      const body: BoardList = { projectId, boards: visible };
      return json(res, 200, body);
    }
    const file = /^\/v1\/boards\/([^/]+)\/files\/([0-9a-f]{64})$/.exec(url.pathname);
    if (file) {
      const boardId = decodeURIComponent(file[1] ?? "");
      const sha = file[2] ?? "";
      const b = boards.get(boardId);
      const mode = b ? modeFor(user, b) : null;
      if (!b || !mode) return json(res, 404, { error: "not found" });
      if (req.method === "GET") {
        const stored = files.get(`${boardId}|${sha}`);
        if (!stored) return json(res, 404, { error: "not found" });
        res.writeHead(200, {
          "content-type": stored.mime,
          "cache-control": "private, max-age=31536000, immutable",
          "x-content-type-options": "nosniff",
        });
        res.end(stored.bytes);
        return;
      }
      if (req.method === "PUT") {
        if (!originOk(req)) return json(res, 403, { error: "origin" });
        if (!user || req.headers["x-cboard-csrf"] !== csrf.get(user))
          return json(res, 403, { error: "csrf" });
        if (mode !== "edit") return json(res, 403, { error: "read only" });
        const mime = (req.headers["content-type"] ?? "").split(";")[0] ?? "";
        if (!(FILE_MIME_TYPES as readonly string[]).includes(mime))
          return json(res, 415, { error: "type" });
        const bytes = await readBody(req, LIMITS.maxFileBytes);
        if (!bytes) return json(res, 413, { error: "too large" });
        if (createHash("sha256").update(bytes).digest("hex") !== sha)
          return json(res, 400, { error: "hash mismatch" });
        const key = `${boardId}|${sha}`;
        const existed = files.has(key);
        files.set(key, { mime, bytes });
        uploadLog.push({ boardId, sha256: sha, mime, bytes: bytes.length, user });
        const body: FileUploadResult = {
          sha256: sha,
          mime: mime as FileUploadResult["mime"],
          byteSize: bytes.length,
          existed,
        };
        return json(res, existed ? 200 : 201, body);
      }
    }
    json(res, 404, { error: "not found" });
  }

  const wss = new WebSocketServer({ noServer: true, maxPayload: LIMITS.maxMessageBytes });
  server.on("upgrade", (req: IncomingMessage, socket: Duplex, head: Buffer) => {
    const match = /^\/ws\/boards\/([^/?]+)/.exec(req.url ?? "");
    const upgrader = cookieUser(req);
    if (!match || !originOk(req) || (upgrader !== null && blocked.has(upgrader))) {
      socket.destroy();
      return;
    }
    wss.handleUpgrade(req, socket, head, (ws) => {
      accept(ws, decodeURIComponent(match[1] ?? ""), cookieUser(req));
    });
  });

  function accept(ws: WebSocket, boardId: string, user: string | null) {
    const b = boards.get(boardId);
    if (!b) {
      ws.close(CLOSE.boardNotFound);
      return;
    }
    const mode = modeFor(user, b);
    if (!mode) {
      ws.close(user ? CLOSE.forbidden : CLOSE.unauthenticated);
      return;
    }
    const conn: Connection = {
      id: randomBytes(6).toString("hex"),
      user,
      boardId,
      socket: ws,
      mode,
      presence: { pointer: null, selection: [], tool: null },
    };
    let greeted = false;
    ws.on("message", (data, isBinary) => {
      if (isBinary) {
        ws.close(CLOSE.badRequest);
        return;
      }
      const parsed = parseClientMessage(Buffer.from(data as Buffer).toString("utf8"));
      if (!parsed.ok) {
        ws.close(parsed.close);
        return;
      }
      const message = parsed.message;
      if (message.type === "hello") {
        helloCount++;
        if (greeted) {
          // Like the real server: one hello per connection.
          ws.close(CLOSE.badRequest, "duplicate_hello");
          return;
        }
        greeted = true;
        connections.add(conn);
        const entry = board(boardId);
        const rows = [...entry.rows.values()].filter(
          (r) => message.lastSeq === null || r.seq > message.lastSeq,
        );
        send(ws, {
          type: "snapshot",
          protocol: PROTOCOL_VERSION,
          boardId,
          surface: b.surface,
          mode: conn.mode,
          seq: entry.seq,
          elements: rows.map((r) => r.element),
          meta: metaOf(rows),
        });
        broadcastPresence(boardId);
        return;
      }
      if (!greeted) {
        ws.close(CLOSE.badRequest);
        return;
      }
      if (message.type === "ping") {
        send(ws, { type: "pong" });
        return;
      }
      if (message.type === "presence") {
        conn.presence = {
          pointer: message.pointer,
          selection: message.selection,
          tool: message.tool,
        };
        for (const c of connections)
          if (c.boardId === boardId && c !== conn)
            send(c.socket, { type: "presence", peers: peersFor(boardId, c) });
        return;
      }
      // ops
      opsLog.push({
        user,
        boardId,
        connectionId: conn.id,
        clientOpId: message.clientOpId,
        elements: message.elements.length,
        receivedAt: Date.now(),
      });
      const entry = board(boardId);
      const staleDelay = user === null ? undefined : staleNext.get(user);
      if (user !== null && staleDelay !== undefined) {
        // Answer this batch late and reject every element as stale with the batch's own copy.
        staleNext.delete(user);
        staleRelease.set(user, () => {
          send(ws, {
            type: "ack",
            clientOpId: message.clientOpId,
            seq: entry.seq,
            accepted: [],
            rejected: message.elements.map((el) => ({
              id: el.id,
              reason: "stale" as const,
              current: { ...el, versionNonce: el.versionNonce + 1 },
            })),
          });
        });
        if (staleDelay >= 0) setTimeout(() => staleRelease.get(user)?.(), staleDelay);
        return;
      }
      const accepted: { id: string; version: number; element?: WireElement }[] = [];
      const rejected: {
        id: string;
        reason: "stale" | "read_only" | "rate_limited";
        current: WireElement | null;
      }[] = [];
      const changed: Stored[] = [];
      for (const incoming of message.elements) {
        const stored = entry.rows.get(incoming.id) ?? null;
        const limit = user === null ? 0 : (rateLimited.get(user) ?? 0);
        if (user !== null && limit > 0) {
          // Like the real server: rate_limited carries no server copy.
          rateLimited.set(user, limit - 1);
          rejected.push({ id: incoming.id, reason: "rate_limited", current: null });
          continue;
        }
        if (conn.mode !== "edit") {
          rejected.push({ id: incoming.id, reason: "read_only", current: stored?.element ?? null });
          continue;
        }
        const decision = decideAccept(
          stored
            ? {
                version: stored.element.version,
                versionNonce: stored.element.versionNonce,
                lastEditorKind: stored.lastEditorKind,
              }
            : null,
          incoming,
          "human",
        );
        if (decision === "stale") {
          rejected.push({ id: incoming.id, reason: "stale", current: stored?.element ?? null });
          continue;
        }
        if (decision === "duplicate") {
          accepted.push({ id: incoming.id, version: incoming.version });
          continue;
        }
        const tie = stored !== null && incoming.version === stored.element.version;
        const element = tie ? { ...incoming, version: stored.element.version + 1 } : incoming;
        const row: Stored = {
          element,
          seq: ++entry.seq,
          lastEditorKind: "human",
          authorKind: stored?.authorKind ?? "human",
        };
        entry.rows.set(element.id, row);
        changed.push(row);
        accepted.push(
          tie
            ? { id: element.id, version: element.version, element }
            : {
                id: element.id,
                version: element.version,
              },
        );
      }
      if (changed.length > 0) {
        const delta: ServerMessage = {
          type: "delta",
          seq: entry.seq,
          elements: changed.map((r) => r.element),
          meta: metaOf(changed),
        };
        for (const c of connections) if (c.boardId === boardId && c !== conn) send(c.socket, delta);
      }
      if (user !== null && withheld.has(user)) return;
      send(ws, { type: "ack", clientOpId: message.clientOpId, seq: entry.seq, accepted, rejected });
    });
    ws.on("close", () => {
      connections.delete(conn);
      broadcastPresence(boardId);
    });
  }

  await new Promise<void>((resolve, reject) => {
    server.once("error", reject);
    server.listen(0, "127.0.0.1", () => {
      resolve();
    });
  });
  const port = (server.address() as AddressInfo).port;

  return {
    origin: `http://127.0.0.1:${String(port)}`,
    port,
    setRole(user, projectId, role) {
      if (role === null) roles.delete(`${user}|${projectId}`);
      else roles.set(`${user}|${projectId}`, role);
    },
    setBoardMode(user, boardId, mode) {
      boardOverrides.set(`${user}|${boardId}`, mode);
      for (const c of connections) {
        if (c.user !== user || c.boardId !== boardId) continue;
        if (mode === null) {
          c.socket.close(CLOSE.forbidden);
          continue;
        }
        c.mode = mode;
        send(c.socket, { type: "perm", mode });
      }
    },
    seed(boardId, elements, authorKind = "human") {
      const entry = board(boardId);
      for (const element of elements)
        entry.rows.set(element.id, {
          element,
          seq: ++entry.seq,
          authorKind,
          lastEditorKind: authorKind,
        });
    },
    inject(boardId, elements) {
      const entry = board(boardId);
      const rows = elements.map((element) => {
        const previous = entry.rows.get(element.id);
        const row: Stored = {
          element,
          seq: ++entry.seq,
          authorKind: previous?.authorKind ?? "agent",
          lastEditorKind: "agent",
        };
        entry.rows.set(element.id, row);
        return row;
      });
      const delta: ServerMessage = {
        type: "delta",
        seq: entry.seq,
        elements: rows.map((r) => r.element),
        meta: metaOf(rows),
      };
      for (const c of connections) if (c.boardId === boardId) send(c.socket, delta);
    },
    staleNext(user, delayMs) {
      staleNext.set(user, delayMs);
    },
    releaseStale(user) {
      const release = staleRelease.get(user);
      staleRelease.delete(user);
      release?.();
    },
    rateLimitNext(user, elements) {
      rateLimited.set(user, elements);
    },
    hellos: () => helloCount,
    withholdAcks(user, on) {
      if (on) withheld.add(user);
      else withheld.delete(user);
    },
    block(user, on) {
      if (on) blocked.add(user);
      else blocked.delete(user);
    },
    disconnect(user) {
      for (const c of connections) if (c.user === user) c.socket.terminate();
    },
    elements(boardId) {
      return [...board(boardId).rows.values()].map((r) => r.element);
    },
    ops: () => [...opsLog],
    uploads: () => [...uploadLog],
    connections(boardId) {
      return [...connections]
        .filter((c) => c.boardId === boardId)
        .map((c) => ({ user: c.user, mode: c.mode }));
    },
    async close() {
      for (const c of connections) c.socket.terminate();
      wss.close();
      server.closeAllConnections();
      await new Promise<void>((resolve) => {
        server.close(() => {
          resolve();
        });
      });
    },
  };
}

/** Base-62 fractional index keys in ascending order (integer part of length 2, up to 3,844). */
export function orderKeys(n: number): string[] {
  const digits = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
  if (n > 62 * 62) throw new Error("too many keys");
  return Array.from(
    { length: n },
    (_, i) => `b${digits[Math.floor(i / 62)] ?? "0"}${digits[i % 62] ?? "0"}`,
  );
}

/** Minimal shape elements; the client's restoreElements fills Excalidraw's defaults. */
export function shapeGrid(options: {
  count: number;
  columns: number;
  width: number;
  height: number;
  gapX: number;
  gapY: number;
  prefix: string;
}): WireElement[] {
  const keys = orderKeys(options.count);
  const types = ["rectangle", "ellipse", "diamond"] as const;
  return keys.map((index, i) => ({
    id: `${options.prefix}-${String(i)}`,
    type: types[i % 3] ?? "rectangle",
    x: (i % options.columns) * (options.width + options.gapX),
    y: Math.floor(i / options.columns) * (options.height + options.gapY),
    width: options.width,
    height: options.height,
    angle: 0,
    strokeColor: "#1e1e1e",
    backgroundColor: i % 3 === 0 ? "#a5d8ff" : "transparent",
    fillStyle: "hachure",
    strokeWidth: 1,
    strokeStyle: "solid",
    roughness: 1,
    opacity: 100,
    seed: 1000 + i,
    version: 1,
    versionNonce: 5000 + i,
    index,
    isDeleted: false,
    groupIds: [],
    frameId: null,
    boundElements: null,
    link: null,
    locked: false,
    roundness: null,
    updated: 1,
  }));
}
