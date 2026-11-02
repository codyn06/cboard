import { createHmac, randomBytes, timingSafeEqual } from "node:crypto";
import { isUuidV7, type HumanSession, type Uuid } from "@cboard/contracts";

/**
 * Development-only signed-cookie sessions. This is NOT production authentication:
 * it proves only that this server minted the cookie for a principal. See README.md.
 */
export const SESSION_COOKIE_NAME = "cboard_session";
export const CSRF_HEADER = "x-cboard-csrf";
export const MIN_SECRET_BYTES = 32;
export const DEFAULT_SESSION_TTL_SECONDS = 8 * 60 * 60;
export const MAX_SESSION_TTL_SECONDS = 24 * 60 * 60;
const CLOCK_SKEW_SECONDS = 30;
const TOKEN_VERSION = "v1";

export interface SessionClaims {
  readonly session_id: string;
  readonly principal_id: Uuid;
  /** Seconds since the epoch. */
  readonly issued_at: number;
  readonly expires_at: number;
}

export interface MintedSession {
  readonly claims: SessionClaims;
  /** The opaque cookie value; a credential, never log it. */
  readonly cookieValue: string;
  /** Double-submit-style token bound to this session; sent in the CSRF header. */
  readonly csrfToken: string;
}

/** Normalizes a configured secret; refuses short secrets so a weak key fails at startup. */
export function sessionKeyFrom(secret: string | Uint8Array): Buffer {
  const key = typeof secret === "string" ? Buffer.from(secret, "utf8") : Buffer.from(secret);
  if (key.length < MIN_SECRET_BYTES) {
    throw new Error(`session secret must be at least ${String(MIN_SECRET_BYTES)} bytes`);
  }
  return key;
}

const b64 = (data: Buffer | string): string => Buffer.from(data).toString("base64url");

function sign(key: Buffer, purpose: string, data: string): Buffer {
  return createHmac("sha256", key)
    .update(`cboard-${purpose}-${TOKEN_VERSION}.`)
    .update(data)
    .digest();
}

function safeEqual(a: Buffer, b: Buffer): boolean {
  return a.length === b.length && timingSafeEqual(a, b);
}

export function mintSession(
  key: Buffer,
  principalId: Uuid,
  options: { now?: Date; ttlSeconds?: number } = {},
): MintedSession {
  const ttl = options.ttlSeconds ?? DEFAULT_SESSION_TTL_SECONDS;
  if (!Number.isInteger(ttl) || ttl < 1 || ttl > MAX_SESSION_TTL_SECONDS) {
    throw new Error(`session ttl must be 1..${String(MAX_SESSION_TTL_SECONDS)} seconds`);
  }
  const issued = Math.floor((options.now ?? new Date()).getTime() / 1000);
  const claims: SessionClaims = {
    session_id: randomBytes(16).toString("hex"),
    principal_id: principalId,
    issued_at: issued,
    expires_at: issued + ttl,
  };
  const payload = b64(JSON.stringify(claims));
  const mac = b64(sign(key, "session", payload));
  return {
    claims,
    cookieValue: `${TOKEN_VERSION}.${payload}.${mac}`,
    csrfToken: csrfTokenFor(key, claims.session_id),
  };
}

export function csrfTokenFor(key: Buffer, sessionId: string): string {
  return b64(sign(key, "csrf", sessionId));
}

/** Verifies signature (timing-safe), shape, and expiry. Returns null for anything else. */
export function verifySession(
  key: Buffer,
  cookieValue: string,
  now: Date = new Date(),
): SessionClaims | null {
  const parts = cookieValue.split(".");
  if (parts.length !== 3 || parts[0] !== TOKEN_VERSION) return null;
  const [, payload, mac] = parts as [string, string, string];
  if (!safeEqual(sign(key, "session", payload), Buffer.from(mac, "base64url"))) return null;
  let parsed: unknown;
  try {
    parsed = JSON.parse(Buffer.from(payload, "base64url").toString("utf8"));
  } catch {
    return null;
  }
  if (typeof parsed !== "object" || parsed === null) return null;
  const o = parsed as Record<string, unknown>;
  const { session_id: sid, principal_id: pid, issued_at: iat, expires_at: exp } = o;
  if (
    typeof sid !== "string" ||
    sid.length === 0 ||
    !isUuidV7(pid) ||
    !Number.isInteger(iat) ||
    !Number.isInteger(exp)
  ) {
    return null;
  }
  const issued = iat as number;
  const expires = exp as number;
  const nowSeconds = Math.floor(now.getTime() / 1000);
  if (expires <= nowSeconds || issued > nowSeconds + CLOCK_SKEW_SECONDS) return null;
  if (expires - issued > MAX_SESSION_TTL_SECONDS) return null;
  return { session_id: sid, principal_id: pid, issued_at: issued, expires_at: expires };
}

export function csrfMatches(
  key: Buffer,
  sessionId: string,
  presented: string | undefined,
): boolean {
  if (presented === undefined) return false;
  return safeEqual(Buffer.from(csrfTokenFor(key, sessionId)), Buffer.from(presented));
}

/** The only constructor of HumanSession: callers must hold verified claims. */
export function humanSessionOf(claims: SessionClaims): HumanSession {
  return {
    kind: "human_session",
    principal_id: claims.principal_id,
    session_id: claims.session_id,
  };
}

export function serializeSessionCookie(
  minted: Pick<MintedSession, "cookieValue" | "claims">,
  options: { secure: boolean; now?: Date },
): string {
  const nowSeconds = Math.floor((options.now ?? new Date()).getTime() / 1000);
  const maxAge = Math.max(0, minted.claims.expires_at - nowSeconds);
  return [
    `${SESSION_COOKIE_NAME}=${minted.cookieValue}`,
    "Path=/",
    `Max-Age=${String(maxAge)}`,
    "HttpOnly",
    "SameSite=Strict",
    ...(options.secure ? ["Secure"] : []),
  ].join("; ");
}

export function clearSessionCookie(secure: boolean): string {
  return [
    `${SESSION_COOKIE_NAME}=`,
    "Path=/",
    "Max-Age=0",
    "HttpOnly",
    "SameSite=Strict",
    ...(secure ? ["Secure"] : []),
  ].join("; ");
}

/** Extracts one cookie by name; a duplicated name is treated as absent (ambiguous). */
export function readCookie(header: string | undefined, name: string): string | null {
  if (!header) return null;
  let found: string | null = null;
  for (const part of header.split(";")) {
    const index = part.indexOf("=");
    if (index < 0) continue;
    if (part.slice(0, index).trim() !== name) continue;
    if (found !== null) return null;
    found = part.slice(index + 1).trim();
  }
  return found;
}
