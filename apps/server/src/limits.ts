import { readCookie, SESSION_COOKIE_NAME, sessionKeyFrom, verifySession } from "@cboard/api";
import { createHash } from "node:crypto";
import type { IncomingMessage, ServerResponse } from "node:http";
import { isIP } from "node:net";

/** One fixed window: at most `limit` hits per `windowMs`. */
export interface RateRule {
  limit: number;
  windowMs: number;
}

export type LimitBucket =
  "auth" | "mcp" | "mcp_public" | "graph_public" | "contributions" | "upload";

export interface BucketRules {
  /** Per client address. */
  ip?: RateRule;
  /** Per presented credential (hashed), when there is one. */
  principal?: RateRule;
  /** All clients together: a ceiling that rotating addresses cannot get around. */
  global?: RateRule;
}
export type RateLimitConfig = Readonly<{ [K in LimitBucket]?: BucketRules | undefined }>;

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
    // Still nearly full of live windows: drop the oldest tenth now, so the next sweep is far off
    // (Map iterates in insertion order).
    let drop = this.windows.size > this.maxKeys * 0.9 ? Math.ceil(this.maxKeys / 10) : 0;
    for (const key of this.windows.keys()) {
      if (drop-- <= 0) break;
      this.windows.delete(key);
    }
  }
}

type HeaderBag = Readonly<Record<string, string | string[] | undefined>>;

/**
 * Which header names the client address. `none`: the socket address only (X-Forwarded-For and
 * CF-Connecting-IP are client-controlled when nothing trusted sits in front). `cloudflare`:
 * CF-Connecting-IP, which Cloudflare overwrites on every request (Render's edge is Cloudflare).
 * A number n: X-Forwarded-For with n proxies appending, the client being the entry n from the
 * right (explicit opt-in; entries further left are attacker-chosen and never read).
 */
export type TrustProxy = "none" | "cloudflare" | number;

const MAX_KEY = 64;

/**
 * The limiter key for an address: IPv4 as is, IPv4-mapped IPv6 as the IPv4 address, any other IPv6
 * as its /64 prefix ("2001:db8:1:2::/64"), since one subscriber usually holds a whole /64.
 */
export function limiterAddress(address: string): string {
  const bare = address.split("%")[0] ?? address; // zone id
  if (isIP(bare) !== 6) return isIP(bare) === 4 ? bare : address;
  const groups = (part: string) =>
    part === ""
      ? []
      : part
          .replace(/(\d+)\.(\d+)\.(\d+)\.(\d+)$/, (_, a: string, b: string, c: string, d: string) =>
            [(Number(a) << 8) | Number(b), (Number(c) << 8) | Number(d)]
              .map((n) => n.toString(16))
              .join(":"),
          )
          .split(":");
  const [head = "", tail] = bare.toLowerCase().split("::");
  const front = groups(head);
  const back = tail === undefined ? [] : groups(tail);
  const full =
    tail === undefined
      ? front
      : [
          ...front,
          ...Array<string>(Math.max(0, 8 - front.length - back.length)).fill("0"),
          ...back,
        ];
  const hex = full.map((g) => parseInt(g, 16));
  if (hex.slice(0, 5).every((g) => g === 0) && hex[5] === 0xffff) {
    const [hi = 0, lo = 0] = hex.slice(6);
    return [hi >> 8, hi & 255, lo >> 8, lo & 255].join(".");
  }
  return `${hex
    .slice(0, 4)
    .map((g) => g.toString(16))
    .join(":")}::/64`;
}

/**
 * The client address, or the socket address when the trusted header is missing or not an IP.
 *
 * Render (checked 2026-11-09): inbound traffic passes Cloudflare, then Render's load balancer
 * (https://render.com/articles/how-render-handles-ddos-attacks). Observed requests carry
 * "x-forwarded-for: <client>, <cloudflare edge>, <render 10.x hop>" plus cf-connecting-ip and
 * true-client-ip equal to the client (arcjet/arcjet-js#3899). The right-most XFF entry is an
 * internal proxy shared by all users, so the hosted default is Cloudflare's own header.
 */
export function clientIp(
  req: { headers: HeaderBag; socket: { remoteAddress?: string | undefined } },
  trust: TrustProxy,
): string {
  const socket = (req.socket.remoteAddress ?? "unknown").slice(0, MAX_KEY);
  let candidate: string | undefined;
  if (trust === "cloudflare") {
    const raw = req.headers["cf-connecting-ip"];
    candidate = typeof raw === "string" ? raw.trim() : undefined;
  } else if (typeof trust === "number" && trust > 0) {
    const raw = req.headers["x-forwarded-for"];
    const joined = Array.isArray(raw) ? raw.join(",") : raw;
    const entries = (joined ?? "")
      .split(",")
      .map((entry) => entry.trim())
      .filter(Boolean);
    candidate = entries[entries.length - trust];
  }
  return candidate !== undefined && isIP(candidate) !== 0 ? candidate.slice(0, MAX_KEY) : socket;
}

function isPrivate(address: string | undefined): boolean {
  if (!address) return false;
  const a = address.replace(/^::ffff:/i, "").toLowerCase();
  return (
    /^(10\.|127\.|192\.168\.|169\.254\.)/.test(a) ||
    /^172\.(1[6-9]|2\d|3[01])\./.test(a) ||
    a === "::1" ||
    /^f[cd]/.test(a)
  );
}

/** What the proxy chain looks like, never any address: for checking the setup on the real host. */
export function proxyShape(req: {
  headers: HeaderBag;
  socket: { remoteAddress?: string | undefined };
}) {
  const xff = req.headers["x-forwarded-for"];
  const joined = Array.isArray(xff) ? xff.join(",") : xff;
  return {
    xffEntries: (joined ?? "").split(",").filter((entry) => entry.trim() !== "").length,
    cfConnectingIp: req.headers["cf-connecting-ip"] !== undefined,
    trueClientIp: req.headers["true-client-ip"] !== undefined,
    socketPrivate: isPrivate(req.socket.remoteAddress),
  };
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
export function principalKey(headers: HeaderBag, cookieOnly = false): string | undefined {
  const auth = headers["authorization"];
  const bearer = typeof auth === "string" ? /^Bearer\s+(\S+)$/i.exec(auth)?.[1] : undefined;
  const cookie = typeof headers["cookie"] === "string" ? headers["cookie"] : "";
  const session = readCookie(cookie, SESSION_COOKIE_NAME);
  const credential = cookieOnly ? session : (bearer ?? session);
  if (!credential) return undefined;
  return createHash("sha256").update(credential).digest("hex").slice(0, 32);
}

/**
 * Sends 429 and returns true when the request is over a limit; false lets it continue. The first
 * request logs the proxy shape once (counts and flags only, never an address or credential).
 */
export function createRequestLimiter(options: {
  config: RateLimitConfig;
  trust: TrustProxy;
  now?: () => number;
  log?: (line: string) => void;
  /** Verifies session cookies so a forged one cannot skip graph_public. Absent: no cookie counts. */
  sessionSecret?: string | Uint8Array;
}): (req: IncomingMessage, res: ServerResponse) => boolean {
  const clock = options.now ? { now: options.now } : {};
  const sessionKey = options.sessionSecret ? sessionKeyFrom(options.sessionSecret) : undefined;
  const signedIn = (req: IncomingMessage) => {
    const cookie = readCookie(
      typeof req.headers.cookie === "string" ? req.headers.cookie : "",
      SESSION_COOKIE_NAME,
    );
    return (
      sessionKey !== undefined &&
      cookie !== null &&
      verifySession(sessionKey, cookie, new Date(options.now?.() ?? Date.now())) !== null
    );
  };
  // Credentials are attacker-chosen, so their keys live apart: garbage values cannot evict
  // address buckets.
  const addresses = new RateLimiter(clock);
  const principals = new RateLimiter(clock);
  const log =
    options.log ??
    ((line: string) => {
      console.warn(line);
    });
  let shapeLogged = false;
  const deny = (res: ServerResponse, retryAfter: number) => {
    res
      .writeHead(429, {
        "content-type": "application/json",
        "retry-after": String(retryAfter),
        "cache-control": "no-store",
      })
      .end('{"error":"RATE_LIMITED"}');
    return true;
  };
  return (req, res) => {
    if (!shapeLogged && options.trust !== "none") {
      shapeLogged = true;
      log(
        JSON.stringify({
          component: "limits",
          event: "proxy_shape",
          trust: options.trust,
          ...proxyShape(req),
        }),
      );
    }
    let pathname: string;
    try {
      // Same parse as the route handlers, so the limiter and the router agree on the path.
      pathname = new URL(req.url ?? "/", "http://127.0.0.1").pathname;
    } catch {
      return false;
    }
    let bucket = limitBucket(req.method ?? "GET", pathname);
    // Tokenless MCP calls (public reads, #193) have their own, stricter per-address bucket.
    if (bucket === "mcp" && req.headers.authorization === undefined) bucket = "mcp_public";
    // Anonymous graph reads: no bearer token and no valid session (a signed-in person is not one).
    if (
      !bucket &&
      req.method === "GET" &&
      pathname.startsWith("/v1/graph/") &&
      req.headers.authorization === undefined &&
      !signedIn(req)
    )
      bucket = "graph_public";
    const rules = bucket ? options.config[bucket] : undefined;
    if (!bucket || !rules) return false;
    // Checked in order; a refused request does not spend the later (shared) allowances.
    if (rules.ip) {
      const hit = addresses.hit(
        `${bucket}:ip:${limiterAddress(clientIp(req, options.trust))}`,
        rules.ip,
      );
      if (!hit.allowed) return deny(res, hit.retryAfterSeconds);
    }
    const principal = rules.principal ? principalKey(req.headers, bucket === "upload") : undefined;
    if (rules.principal && principal) {
      const hit = principals.hit(`${bucket}:p:${principal}`, rules.principal);
      if (!hit.allowed) return deny(res, hit.retryAfterSeconds);
    }
    if (rules.global) {
      const hit = addresses.hit(`${bucket}:global`, rules.global);
      if (!hit.allowed) return deny(res, hit.retryAfterSeconds);
    }
    return false;
  };
}

const MINUTE = 60_000;

/** Hosted defaults per minute. Generous for people and agents; tight for sign-in. */
export const DEFAULT_RATE_LIMITS: RateLimitConfig = {
  auth: { ip: { limit: 20, windowMs: MINUTE }, global: { limit: 300, windowMs: MINUTE } },
  mcp: { ip: { limit: 600, windowMs: MINUTE }, principal: { limit: 300, windowMs: MINUTE } },
  // No token: public reads only, 60 requests per minute per address (owner 2026-11-22, #193).
  mcp_public: { ip: { limit: 60, windowMs: MINUTE } },
  // No token or session, GET /v1/graph/*: 120 per minute per address.
  graph_public: { ip: { limit: 120, windowMs: MINUTE } },
  contributions: {
    ip: { limit: 120, windowMs: MINUTE },
    principal: { limit: 60, windowMs: MINUTE },
  },
  upload: { ip: { limit: 60, windowMs: MINUTE }, principal: { limit: 30, windowMs: MINUTE } },
};
