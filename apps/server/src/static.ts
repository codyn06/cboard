import { createReadStream } from "node:fs";
import { realpath, stat } from "node:fs/promises";
import type { IncomingMessage, ServerResponse } from "node:http";
import { extname, posix, resolve, sep } from "node:path";
import { HOSTED_HEADERS, htmlCsp } from "./headers.js";

const TYPES: Readonly<Record<string, string>> = {
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".mjs": "text/javascript; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".json": "application/json; charset=utf-8",
  ".map": "application/json; charset=utf-8",
  ".svg": "image/svg+xml",
  ".png": "image/png",
  ".jpg": "image/jpeg",
  ".jpeg": "image/jpeg",
  ".gif": "image/gif",
  ".webp": "image/webp",
  ".ico": "image/x-icon",
  ".woff": "font/woff",
  ".woff2": "font/woff2",
  ".ttf": "font/ttf",
  ".txt": "text/plain; charset=utf-8",
  ".wasm": "application/wasm",
};

/** Paths owned by the server; the static handler never answers them. */
const RESERVED = ["/v1", "/ws", "/mcp", "/healthz"];
export function isReservedPath(pathname: string): boolean {
  return RESERVED.some((prefix) => pathname === prefix || pathname.startsWith(prefix + "/"));
}

// Vite emits content-hashed names such as App-CSP0L5r3.js; those never change.
const HASHED = /-[A-Za-z0-9_-]{8,}\.[a-z0-9]+$/;

/**
 * Serves a built single-page app from `root`: exact files, otherwise index.html for extensionless
 * GET/HEAD paths. Returns true when it answered the request.
 */
export interface StaticOptions {
  /** Hosted mode: referrer, framing and HSTS headers on every response. */
  securityHeaders?: boolean;
  /** Extra connect-src origins in the HTML Content-Security-Policy (the Supabase project). */
  connectSources?: readonly string[];
}

export function createStaticHandler(rootDir: string, options: StaticOptions = {}) {
  const root = resolve(rootDir);
  const htmlHeaders = {
    ...HOSTED_HEADERS,
    "content-security-policy": htmlCsp(options.connectSources),
  };
  let rootReal: Promise<string> | undefined;
  const realRoot = () => (rootReal ??= realpath(root));

  const send = async (
    req: IncomingMessage,
    res: ServerResponse,
    file: string,
    cache: string,
  ): Promise<void> => {
    const size = (await stat(file)).size;
    res.writeHead(200, {
      "content-type": TYPES[extname(file).toLowerCase()] ?? "application/octet-stream",
      "content-length": size,
      "cache-control": cache,
      "x-content-type-options": "nosniff",
      ...(options.securityHeaders
        ? extname(file).toLowerCase() === ".html"
          ? htmlHeaders
          : HOSTED_HEADERS
        : {}),
    });
    if (req.method === "HEAD") {
      res.end();
      return;
    }
    await new Promise<void>((done) => {
      const stream = createReadStream(file);
      stream.on("error", () => {
        res.destroy();
        done();
      });
      res.on("close", () => {
        stream.destroy();
        done();
      });
      stream.pipe(res);
    });
  };

  /** The real path of a regular file inside the root, or undefined. */
  const lookup = async (relative: string): Promise<string | undefined> => {
    const candidate = resolve(root, "." + posix.sep + relative);
    if (candidate !== root && !candidate.startsWith(root + sep)) return undefined;
    try {
      const real = await realpath(candidate);
      const base = await realRoot();
      if (!real.startsWith(base + sep)) return undefined;
      return (await stat(real)).isFile() ? real : undefined;
    } catch {
      return undefined;
    }
  };

  return async (req: IncomingMessage, res: ServerResponse): Promise<boolean> => {
    if (req.method !== "GET" && req.method !== "HEAD") return false;
    const raw = (req.url ?? "/").split("?")[0] ?? "/";
    if (isReservedPath(raw.toLowerCase())) return false;
    let pathname: string;
    try {
      pathname = decodeURIComponent(raw);
    } catch {
      res.writeHead(400).end();
      return true;
    }
    if (pathname.includes("\0") || pathname.includes("\\")) {
      res.writeHead(400).end();
      return true;
    }
    const normalized = posix.normalize(pathname);
    if (normalized.split("/").includes("..")) {
      res.writeHead(400).end();
      return true;
    }
    // Reserved prefixes and dotfiles are judged on the decoded, normalised path.
    if (isReservedPath(normalized.toLowerCase())) return false;
    if (normalized.split("/").some((segment) => segment.startsWith("."))) {
      res.writeHead(404, { "content-type": "text/plain; charset=utf-8" }).end("Not found");
      return true;
    }
    const wanted = normalized.replace(/^\/+/, "");
    if (wanted !== "" && !wanted.endsWith("/")) {
      const file = await lookup(wanted);
      if (file) {
        const immutable = HASHED.test(wanted) && wanted.startsWith("assets/");
        await send(
          req,
          res,
          file,
          immutable ? "public, max-age=31536000, immutable" : "public, max-age=3600",
        );
        return true;
      }
      // A missing file with an extension is a missing asset, not an app route.
      if (extname(wanted) !== "") {
        res.writeHead(404, { "content-type": "text/plain; charset=utf-8" }).end("Not found");
        return true;
      }
    }
    const index = await lookup("index.html");
    if (!index) {
      res.writeHead(404, { "content-type": "text/plain; charset=utf-8" }).end("Not found");
      return true;
    }
    await send(req, res, index, "no-cache");
    return true;
  };
}
