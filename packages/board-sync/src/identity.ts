import { timingSafeEqual } from "node:crypto";
import type { IncomingMessage } from "node:http";
import {
  CSRF_HEADER,
  SESSION_COOKIE_NAME,
  csrfTokenFor,
  readCookie,
  sessionKeyFrom,
  verifySession,
} from "@cboard/api";

/** Browser identity from the API's signed session cookie (packages/api/src/session.ts). */
export type Identity =
  | { kind: "anonymous" }
  /** `expiresAt`: session expiry in ms since the epoch. */
  | { kind: "human"; userId: string; sessionId: string; expiresAt: number }
  /** A session cookie was presented but did not verify (forged, expired, ambiguous). */
  | { kind: "invalid" };

function header(req: IncomingMessage, name: string): string | undefined {
  const value = req.headers[name];
  return Array.isArray(value) ? value.join(",") : value;
}

export function createIdentity(options: {
  sessionSecret: string | Uint8Array;
  allowedOrigins: readonly string[];
  now: () => Date;
}) {
  const key = sessionKeyFrom(options.sessionSecret);

  function identify(req: IncomingMessage): Identity {
    const cookieHeader = req.headers.cookie;
    const raw = readCookie(cookieHeader, SESSION_COOKIE_NAME);
    if (raw === null) {
      // A duplicated session cookie is ambiguous: refuse rather than fall back to anonymous.
      const presented = cookieHeader?.split(";").some((part) => {
        return part.split("=")[0]?.trim() === SESSION_COOKIE_NAME;
      });
      return presented ? { kind: "invalid" } : { kind: "anonymous" };
    }
    const claims = verifySession(key, raw, options.now());
    return claims
      ? {
          kind: "human",
          userId: claims.principal_id,
          sessionId: claims.session_id,
          expiresAt: claims.expires_at * 1000,
        }
      : { kind: "invalid" };
  }

  /**
   * Same rules as the API's checkCrossSite: Sec-Fetch-Site cross-site is refused always;
   * state-changing requests (and socket upgrades) need an allow-listed Origin, or the
   * request's own origin when no allow-list is configured.
   */
  function sameOrigin(req: IncomingMessage, mutating: boolean): boolean {
    const fetchSite = header(req, "sec-fetch-site");
    if (fetchSite === "cross-site") return false;
    if (!mutating) return true;
    const origin = header(req, "origin");
    if (origin === undefined) return fetchSite === "same-origin";
    const encrypted = (req.socket as { encrypted?: boolean }).encrypted === true;
    const allowed =
      options.allowedOrigins.length > 0
        ? options.allowedOrigins
        : [`${encrypted ? "https" : "http"}://${header(req, "host") ?? ""}`];
    return allowed.includes(origin);
  }

  function csrfValid(req: IncomingMessage, sessionId: string): boolean {
    const presented = req.headers[CSRF_HEADER];
    if (typeof presented !== "string") return false;
    const expected = Buffer.from(csrfTokenFor(key, sessionId));
    const actual = Buffer.from(presented);
    return expected.length === actual.length && timingSafeEqual(expected, actual);
  }

  return { identify, sameOrigin, csrfValid };
}
