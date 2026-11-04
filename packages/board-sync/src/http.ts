import { createHash } from "node:crypto";
import type { IncomingMessage, ServerResponse } from "node:http";
import {
  FILE_MIME_TYPES,
  LIMITS,
  type BoardList,
  type FileUploadResult,
} from "@cboard/board-protocol";
import type pg from "pg";
import type { Identity } from "./identity.js";
import { boardAccess, isUuid, projectMode, readFile, writeFile } from "./store.js";

/**
 * HTTP side of the board contract (packages/board-protocol/src/http.ts):
 * GET /v1/projects/{id}/boards, GET and PUT /v1/boards/{id}/files/{sha256}.
 * Errors use the API's `{ error: { code, message } }` shape. Nothing here serves state
 * files or secrets: only database rows the caller may read.
 */

class HttpError extends Error {
  constructor(
    readonly status: number,
    readonly code: string,
    message: string,
  ) {
    super(message);
  }
}

const SHA256 = /^[0-9a-f]{64}$/;
const BASE_HEADERS = { "cache-control": "no-store", "x-content-type-options": "nosniff" };

function sendJson(res: ServerResponse, status: number, body: unknown, close = false) {
  const text = JSON.stringify(body);
  res.writeHead(status, {
    ...BASE_HEADERS,
    "content-type": "application/json; charset=utf-8",
    "content-length": Buffer.byteLength(text),
    ...(close ? { connection: "close" } : {}),
  });
  res.end(text);
}

/** Bytes read past a rejected body before the connection is cut. */
const MAX_OVERRUN_BYTES = 1024 * 1024;

const tooLarge = () => new HttpError(413, "BODY_TOO_LARGE", "file exceeds the size limit");

/**
 * Bounded body read: 413 up front when Content-Length exceeds `limit`; otherwise 413 once
 * the stream does. Excess bytes are counted, not buffered, and the stream is destroyed after
 * MAX_OVERRUN_BYTES past the limit.
 */
function readBody(req: IncomingMessage, limit: number): Promise<Buffer> {
  const declared = Number(req.headers["content-length"]);
  if (Number.isFinite(declared) && declared > limit) return Promise.reject(tooLarge());
  return new Promise((resolve, reject) => {
    const chunks: Buffer[] = [];
    let size = 0;
    req.on("data", (chunk: Buffer) => {
      size += chunk.length;
      if (size > limit + MAX_OVERRUN_BYTES) {
        req.destroy();
        reject(tooLarge());
      } else if (size > limit) chunks.length = 0;
      else chunks.push(chunk);
    });
    req.on("end", () => {
      if (size > limit) reject(tooLarge());
      else resolve(Buffer.concat(chunks));
    });
    req.on("error", reject);
  });
}

/** Drains an unread body (so the client sees the status), bounded in bytes and time. */
function drain(req: IncomingMessage, limit: number): Promise<void> {
  if (req.readableEnded || req.destroyed) return Promise.resolve();
  return new Promise((resolve) => {
    let size = 0;
    const timer = setTimeout(done, 2000);
    function done() {
      clearTimeout(timer);
      resolve();
    }
    req.on("data", (chunk: Buffer) => {
      size += chunk.length;
      if (size > limit + MAX_OVERRUN_BYTES) {
        req.destroy();
        done();
      }
    });
    req.once("end", done);
    req.once("close", done);
    req.resume();
  });
}

export interface HttpDeps {
  pool: pg.Pool;
  identify: (req: IncomingMessage) => Identity;
  /** True when a state-changing request carries a same-origin proof and CSRF token. */
  sameOrigin: (req: IncomingMessage, mutating: boolean) => boolean;
  csrfValid: (req: IncomingMessage, sessionId: string) => boolean;
}

/** Unknown or invisible resources: 401 for anonymous callers, 404 otherwise. */
const hidden = (identity: Identity) =>
  identity.kind !== "human"
    ? new HttpError(401, "UNAUTHENTICATED", "sign in to view this board")
    : new HttpError(404, "NOT_FOUND", "not found");

export function createHttpHandler(deps: HttpDeps) {
  async function listBoards(req: IncomingMessage, res: ServerResponse, projectId: string) {
    const identity = deps.identify(req);
    const userId = identity.kind === "human" ? identity.userId : null;
    const mode = await projectMode(deps.pool, projectId, userId);
    if (!mode) throw hidden(identity);
    const { rows } = await deps.pool.query<{
      id: string;
      surface: "human" | "ai";
      name: string;
      source_board_ids: string[] | null;
    }>(
      `SELECT id, surface, name, source_board_ids FROM whiteboards
        WHERE project_id = $1 AND NOT archived ORDER BY surface DESC, created_at, id`,
      [projectId],
    );
    const body: BoardList = {
      projectId,
      boards: rows.map((r) => ({
        id: r.id,
        projectId,
        surface: r.surface,
        name: r.name,
        sourceBoardIds: r.source_board_ids,
        mode,
      })),
    };
    sendJson(res, 200, body);
  }

  async function getFile(req: IncomingMessage, res: ServerResponse, boardId: string, sha: string) {
    const identity = deps.identify(req);
    const access = await boardAccess(
      deps.pool,
      boardId,
      identity.kind === "human" ? identity.userId : null,
    );
    if (!access?.mode) throw hidden(identity);
    if (!SHA256.test(sha)) throw new HttpError(404, "NOT_FOUND", "not found");
    const file = await readFile(deps.pool, boardId, sha);
    if (!file) throw new HttpError(404, "NOT_FOUND", "not found");
    res.writeHead(200, {
      "content-type": file.mime,
      "content-length": file.data.length,
      "cache-control": "private, max-age=31536000, immutable",
      "x-content-type-options": "nosniff",
      "content-security-policy": "default-src 'none'; sandbox",
    });
    res.end(file.data);
  }

  async function putFile(req: IncomingMessage, res: ServerResponse, boardId: string, sha: string) {
    const identity = deps.identify(req);
    if (!deps.sameOrigin(req, true))
      throw new HttpError(403, "CROSS_SITE", "cross-site request refused");
    if (identity.kind !== "human")
      throw new HttpError(401, "UNAUTHENTICATED", "a session is required");
    if (!deps.csrfValid(req, identity.sessionId))
      throw new HttpError(403, "CSRF_REJECTED", "missing or invalid CSRF token");
    if (!SHA256.test(sha)) throw new HttpError(400, "BAD_HASH", "sha256 must be 64 hex digits");
    const access = await boardAccess(deps.pool, boardId, identity.userId);
    if (!access?.mode) throw hidden(identity);
    if (access.mode !== "edit") throw new HttpError(403, "READ_ONLY", "edit permission required");
    const type = (req.headers["content-type"] ?? "").split(";")[0]?.trim().toLowerCase() ?? "";
    const mime = FILE_MIME_TYPES.find((m) => m === type);
    if (!mime)
      throw new HttpError(
        415,
        "UNSUPPORTED_MEDIA_TYPE",
        `use one of ${FILE_MIME_TYPES.join(", ")}`,
      );
    const body = await readBody(req, LIMITS.maxFileBytes);
    if (body.length === 0) throw new HttpError(400, "EMPTY_BODY", "the file is empty");
    if (createHash("sha256").update(body).digest("hex") !== sha)
      throw new HttpError(400, "HASH_MISMATCH", "content does not match the sha256 in the path");
    const result = await writeFile(deps.pool, boardId, sha, mime, body, identity.userId);
    if (result.kind === "quota")
      throw new HttpError(413, "QUOTA_EXCEEDED", "project upload quota exceeded");
    const out: FileUploadResult = {
      sha256: sha,
      mime: result.mime as FileUploadResult["mime"],
      byteSize: result.byteSize,
      existed: result.existed,
    };
    sendJson(res, result.existed ? 200 : 201, out);
  }

  /** Returns false when the path is not a board route. */
  return async function handle(req: IncomingMessage, res: ServerResponse): Promise<boolean> {
    const url = new URL(req.url ?? "/", "http://127.0.0.1");
    const parts = url.pathname.split("/").filter(Boolean);
    const boards = parts.length === 4 && parts[1] === "projects" && parts[3] === "boards";
    const files = parts.length === 5 && parts[1] === "boards" && parts[3] === "files";
    if (parts[0] !== "v1" || (!boards && !files)) return false;
    const mutating = req.method === "PUT";
    try {
      if (req.headers.authorization !== undefined)
        throw new HttpError(403, "BROWSER_ONLY", "agents use the MCP board tools");
      if (!deps.sameOrigin(req, false))
        throw new HttpError(403, "CROSS_SITE", "cross-site request refused");
      if (deps.identify(req).kind === "invalid")
        throw new HttpError(401, "UNAUTHENTICATED", "invalid or expired session");
      let id = "";
      try {
        id = decodeURIComponent(parts[2] ?? "");
      } catch {
        // Left empty: an undecodable id is not a UUID.
      }
      if (boards) {
        if (req.method !== "GET") throw new HttpError(405, "METHOD_NOT_ALLOWED", "use GET");
        if (!isUuid(id)) throw hidden(deps.identify(req));
        await listBoards(req, res, id);
      } else if (req.method === "GET") {
        if (!isUuid(id)) throw hidden(deps.identify(req));
        await getFile(req, res, id, parts[4] ?? "");
      } else if (mutating) {
        await putFile(req, res, id, parts[4] ?? "");
      } else {
        throw new HttpError(405, "METHOD_NOT_ALLOWED", "use GET or PUT");
      }
    } catch (error) {
      if (res.headersSent) {
        res.destroy();
        return true;
      }
      if (error instanceof HttpError) {
        // An unread upload body is drained before answering so the client sees the status.
        if (mutating) await drain(req, LIMITS.maxFileBytes);
        sendJson(
          res,
          error.status,
          { error: { code: error.code, message: error.message } },
          mutating && !req.readableEnded,
        );
      } else {
        sendJson(res, 500, { error: { code: "INTERNAL", message: "internal error" } });
      }
    }
    return true;
  };
}
