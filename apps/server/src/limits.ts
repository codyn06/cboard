import { createHash } from "node:crypto";
import type { IncomingMessage, ServerResponse } from "node:http";

/** One fixed window: at most `limit` hits per `windowMs`. */
export interface RateRule {
  limit: number;
  windowMs: number;
}

export type LimitBucket = "auth" | "mcp" | "contributions" | "upload";

/** Per-bucket rules. `ip` always applies; `principal` applies when a credential is presented. */
export type RateLimitConfig = Readonly<
  Record<LimitBucket, { ip?: RateRule; principal?: RateRule } | undefined>
>;

interface Window {
  start: number;
  count: number;
}

/**
 * In-memory fixed-window counters. Memory is bounded: when `maxKeys` is reached, expired windows
 * are swept first, then the oldest keys are dropped. State is per process (one Render instance);
 * a restart resets it.
 */
export class RateLimiter {
  private readonly windows = new Map<string, Window & { windowMs: number }>();
  private readonly now: () => number;
  private readonly maxKeys: number;

  constructor(options: { now?: () => number; maxKeys?: number } = {}) {
    this.now = options.now ?? Date.now;
    this.maxKeys = options.maxKeys ?? 50_000;
  }

  get size(): number {
    return this.windows.size;
  }

  hit(key: string, rule: RateRule): { allowed: boolean; retryAfterSeconds: number } {
    const now = this.now();
    let window = this.windows.get(key);
    if (window && now - window.start >= window.windowMs) {
      this.windows.delete(key);
      window = undefined;
    }
    if (!window) {
      if (this.windows.size >= this.maxKeys) this.evict(now);
      window = { start: now, count: 0, windowMs: rule.windowMs };
      this.windows.set(key, window);
    }
    window.count += 1;
    if (window.count <= rule.limit) return { allowed: true, retryAfterSeconds: 0 };
    return {
      allowed: false,
      retryAfterSeconds: Math.max(1, Math.ceil((window.start + rule.windowMs - now) / 1000)),
    };
  }

  private evict(now: number): void {
    for (const [key, window] of this.windows) {
      if (now - window.start >= window.windowMs) this.windows.delete(key);
    }
    // Still full of live windows: drop the oldest tenth (Map iterates in insertion order).
    let drop = this.windows.size >= this.maxKeys ? Math.ceil(this.maxKeys / 10) : 0;
    for (const key of this.windows.keys()) {
      if (drop-- <= 0) break;
      this.windows.delete(key);
    }
  }
}

type HeaderBag = Readonly<Record<string, string | string[] | undefined>>;

/**
 * The client address. `trustedHops` is how many proxies append to X-Forwarded-For (each adds the
 * address it saw): 0 ignores the header and uses the socket (default; the header is
 * client-controlled). Otherwise the client is the entry `trustedHops` positions from the right.
 * Entries further left are attacker-chosen and never read. A missing or too-short header falls back to the socket address.
 *
 * Render (verified 2026-11-09): all inbound traffic passes Cloudflare, then Render's load
 * balancer, and docs (https://render.com/articles/how-render-handles-ddos-attacks) say to read
 * the client from x-forwarded-for, not the socket. Observed headers (arcjet/arcjet-js#3899) are
 * "<client>, <cloudflare edge>, <render 10.x hop>", so the client sits 3 from the right and the
 * right-most entry is an internal proxy shared by all users. Hence the hop count, default 3.
 */
export function clientIp(
  req: { headers: HeaderBag; socket: { remoteAddress?: string | undefined } },
  trustedHops: number,
): string {
  const socket = req.socket.remoteAddress ?? "unknown";
  if (trustedHops <= 0) return socket;
  const raw = req.headers["x-forwarded-for"];
  const joined = Array.isArray(raw) ? raw.join(",") : raw;
  if (!joined) return socket;
  const entries = joined
    .split(",")
    .map((entry) => entry.trim())
    .filter(Boolean);
  const entry = entries[entries.length - trustedHops];
  return entry ?? socket;
}

const UUID = /^[0-9a-f-]{36}$/i;

/** Which limited route a request is, from method and path only. */
export function limitBucket(method: string, pathname: string): LimitBucket | undefined {
  const s = pathname.split("/").filter(Boolean);
  if (method === "POST" && s.length === 1 && s[0] === "mcp") return "mcp";
  if (s[0] !== "v1") return undefined;
  if (method === "POST" && s.length === 3 && s[1] === "auth" && s[2] === "session") return "auth";
  if (
    method === "POST" &&
    s.length === 5 &&
    s[1] === "graph" &&
    s[2] === "projects" &&
    s[4] === "contributions" &&
    UUID.test(s[3] ?? "")
  )
    return "contributions";
  if (method === "PUT" && s.length === 5 && s[1] === "boards" && s[3] === "files") return "upload";
  if (method === "POST" && s.length === 5 && s[1] === "workspaces" && s[3] === "ingest")
    return "upload";
  return undefined;
}

/** An opaque key for the presented credential (bearer token or session cookie), never the credential. */
export function principalKey(headers: HeaderBag): string | undefined {
  const auth = headers["authorization"];
  const bearer = typeof auth === "string" ? /^Bearer\s+(\S+)$/i.exec(auth)?.[1] : undefined;
  const cookie = typeof headers["cookie"] === "string" ? headers["cookie"] : "";
  const session = /(?:^|;\s*)cboard_session=([^;]+)/.exec(cookie)?.[1];
  const credential = bearer ?? session;
  if (!credential) return undefined;
  return createHash("sha256").update(credential).digest("hex").slice(0, 32);
}

/** Sends 429 and returns true when the request is over a limit; false lets it continue. */
export function createRequestLimiter(options: {
  config: RateLimitConfig;
  trustedHops: number;
  now?: () => number;
}): (req: IncomingMessage, res: ServerResponse) => boolean {
  const limiter = new RateLimiter(options.now ? { now: options.now } : {});
  return (req, res) => {
    const pathname = (req.url ?? "/").split("?")[0] ?? "/";
    const bucket = limitBucket(req.method ?? "GET", pathname);
    const rules = bucket ? options.config[bucket] : undefined;
    if (!bucket || !rules) return false;
    let retryAfter = 0;
    if (rules.ip) {
      const ip = clientIp(req, options.trustedHops);
      retryAfter = Math.max(
        retryAfter,
        limiter.hit(`${bucket}:ip:${ip}`, rules.ip).retryAfterSeconds,
      );
    }
    const principal = rules.principal ? principalKey(req.headers) : undefined;
    if (rules.principal && principal) {
      retryAfter = Math.max(
        retryAfter,
        limiter.hit(`${bucket}:p:${principal}`, rules.principal).retryAfterSeconds,
      );
    }
    if (retryAfter === 0) return false;
    res
      .writeHead(429, {
        "content-type": "application/json",
        "retry-after": String(retryAfter),
        "cache-control": "no-store",
      })
      .end('{"error":"RATE_LIMITED"}');
    return true;
  };
}

const MINUTE = 60_000;

/** Hosted defaults per minute. Generous for people and agents; tight for sign-in. */
export const DEFAULT_RATE_LIMITS: RateLimitConfig = {
  auth: { ip: { limit: 20, windowMs: MINUTE } },
  mcp: { ip: { limit: 600, windowMs: MINUTE }, principal: { limit: 300, windowMs: MINUTE } },
  contributions: {
    ip: { limit: 120, windowMs: MINUTE },
    principal: { limit: 60, windowMs: MINUTE },
  },
  upload: { ip: { limit: 60, windowMs: MINUTE }, principal: { limit: 30, windowMs: MINUTE } },
};
