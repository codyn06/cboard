import type { IncomingHttpHeaders } from "node:http";
import type { Principal } from "../shared/types";
import { HttpError } from "./errors";
import type { Store } from "./store";

export const COOKIE_NAME = "mvp_user";

export function parseCookies(header: string | undefined): Record<string, string> {
  const out: Record<string, string> = {};
  if (!header) return out;
  for (const part of header.split(";")) {
    const idx = part.indexOf("=");
    if (idx < 0) continue;
    out[part.slice(0, idx).trim()] = decodeURIComponent(part.slice(idx + 1).trim());
  }
  return out;
}

export function bearerFrom(
  headers: IncomingHttpHeaders,
  queryToken?: string | null,
): string | undefined {
  const auth = headers.authorization;
  if (auth !== undefined) {
    // A present Authorization header must be a well-formed Bearer credential; never fall back to anonymous.
    const m = /^bearer\s+(\S+)\s*$/i.exec(auth);
    if (!m?.[1])
      throw new HttpError(
        401,
        "TOKEN_INVALID",
        "Malformed Authorization header; expected 'Bearer <token>'.",
      );
    return m[1];
  }
  return queryToken ?? undefined;
}

export interface AuthResult {
  principal: Principal;
  /** True when the request was authenticated by a bearer token (agent). */
  viaBearer: boolean;
}

/**
 * Resolve the caller. A bearer token wins over a cookie. An unknown or revoked
 * bearer token is an error (never silently downgraded to anonymous).
 */
export function authenticate(
  store: Store,
  headers: IncomingHttpHeaders,
  queryToken?: string | null,
): AuthResult {
  const bearer = bearerFrom(headers, queryToken);
  if (bearer) {
    const token = store.getTokenByValue(bearer);
    if (!token || token.revokedAt) {
      throw new HttpError(401, "TOKEN_INVALID", "Unknown or revoked agent token.");
    }
    return {
      principal: {
        kind: "agent",
        tokenId: token.id,
        userId: token.userId,
        projectId: token.projectId,
      },
      viaBearer: true,
    };
  }
  const userId = parseCookies(headers.cookie)[COOKIE_NAME];
  if (userId && store.getUser(userId)) {
    return { principal: { kind: "human", userId }, viaBearer: false };
  }
  return { principal: { kind: "anonymous" }, viaBearer: false };
}

export function principalLabel(store: Store, p: Principal): string {
  if (p.kind === "human") return store.getUser(p.userId)?.name ?? p.userId;
  if (p.kind === "agent") return store.getToken(p.tokenId)?.label ?? p.tokenId;
  return "Anonymous";
}
