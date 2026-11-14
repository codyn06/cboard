import type { IncomingMessage, ServerResponse } from "node:http";

export class HttpError extends Error {
  constructor(
    readonly status: number,
    readonly code: string,
    message: string,
    /** Seconds for a Retry-After header (429 rate limits). */
    readonly retryAfter?: number,
  ) {
    super(message);
  }
}

const BASE_HEADERS = {
  "cache-control": "no-store",
  "x-content-type-options": "nosniff",
} as const;

export function sendRaw(
  res: ServerResponse,
  status: number,
  body: string,
  extraHeaders: Record<string, string | string[]> = {},
): void {
  res.writeHead(status, {
    ...BASE_HEADERS,
    "content-type": "application/json; charset=utf-8",
    "content-length": Buffer.byteLength(body),
    ...extraHeaders,
  });
  res.end(body);
}

export function sendJson(
  res: ServerResponse,
  status: number,
  body: unknown,
  extraHeaders: Record<string, string | string[]> = {},
): void {
  sendRaw(res, status, JSON.stringify(body), extraHeaders);
}

export function sendError(res: ServerResponse, error: HttpError): void {
  sendJson(
    res,
    error.status,
    { error: { code: error.code, message: error.message } },
    error.status === 413
      ? { connection: "close" }
      : error.retryAfter === undefined
        ? {}
        : { "retry-after": String(error.retryAfter) },
  );
}

/** Reads a bounded body. Rejects with 413 before buffering more than `limit` bytes. */
export function readBody(req: IncomingMessage, limit: number): Promise<Buffer> {
  const declared = Number(req.headers["content-length"] ?? 0);
  if (Number.isFinite(declared) && declared > limit) {
    req.resume();
    return Promise.reject(
      new HttpError(413, "BODY_TOO_LARGE", `body exceeds ${String(limit)} bytes`),
    );
  }
  return new Promise((resolve, reject) => {
    const chunks: Buffer[] = [];
    let size = 0;
    let failed = false;
    req.on("data", (chunk: Buffer) => {
      if (failed) return;
      size += chunk.length;
      if (size > limit) {
        failed = true;
        chunks.length = 0;
        reject(new HttpError(413, "BODY_TOO_LARGE", `body exceeds ${String(limit)} bytes`));
        return;
      }
      chunks.push(chunk);
    });
    req.on("end", () => {
      if (!failed) resolve(Buffer.concat(chunks));
    });
    req.on("error", (error) => {
      if (!failed) reject(error);
    });
  });
}

export function parseJson(body: Buffer): unknown {
  try {
    return JSON.parse(body.toString("utf8")) as unknown;
  } catch {
    throw new HttpError(400, "BAD_JSON", "request body is not valid JSON");
  }
}

export function isJsonContentType(req: IncomingMessage): boolean {
  const type = req.headers["content-type"];
  return typeof type === "string" && /^application\/json\s*(;|$)/i.test(type);
}
