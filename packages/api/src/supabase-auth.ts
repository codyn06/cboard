import { createRemoteJWKSet, jwtVerify, type JWTVerifyGetKey } from "jose";

/** A Supabase access token that failed verification. The message never contains the token. */
export class SupabaseTokenError extends Error {
  override readonly name = "SupabaseTokenError";
}

export interface SupabaseIdentity {
  /** Supabase user id (`sub`). */
  readonly subject: string;
  /** Lowercased email. Supabase issues tokens only to confirmed users. */
  readonly email: string;
}

export interface SupabaseVerifier {
  verify(accessToken: string): Promise<SupabaseIdentity>;
}

export interface SupabaseVerifierOptions {
  /** `<project url>/auth/v1` */
  issuer: string;
  /** Key set; defaults to the project's published JWKS (cached by jose). */
  jwks?: JWTVerifyGetKey;
  now?: () => Date;
}

const MAX_TOKEN_LENGTH = 8192;

/** `https://<ref>.supabase.co` → its auth issuer. */
export function supabaseIssuer(projectUrl: string): string {
  return `${projectUrl.replace(/\/+$/, "")}/auth/v1`;
}

export function createSupabaseVerifier(options: SupabaseVerifierOptions): SupabaseVerifier {
  const jwks =
    options.jwks ??
    createRemoteJWKSet(new URL(`${options.issuer}/.well-known/jwks.json`), {
      timeoutDuration: 5000,
      cooldownDuration: 30_000,
    });
  return {
    async verify(accessToken) {
      if (!accessToken || accessToken.length > MAX_TOKEN_LENGTH) {
        throw new SupabaseTokenError("invalid access token");
      }
      let payload: Record<string, unknown>;
      try {
        ({ payload } = await jwtVerify(accessToken, jwks, {
          algorithms: ["ES256"],
          issuer: options.issuer,
          audience: "authenticated",
          requiredClaims: ["exp", "sub"],
          clockTolerance: 30,
          ...(options.now ? { currentDate: options.now() } : {}),
        }));
      } catch {
        throw new SupabaseTokenError("invalid access token");
      }
      const { sub, email, is_anonymous: anonymous } = payload;
      // A token issued to an OAuth client (#34) is never a sign-in: it must not become a session.
      if ("client_id" in payload) throw new SupabaseTokenError("invalid access token");
      if (anonymous === true) throw new SupabaseTokenError("anonymous sign-in is not allowed");
      if (typeof sub !== "string" || sub.length === 0 || sub.length > 255) {
        throw new SupabaseTokenError("invalid access token");
      }
      if (typeof email !== "string" || !/^[^@\s]+@[^@\s]+$/.test(email.trim())) {
        throw new SupabaseTokenError("access token has no email");
      }
      return { subject: sub, email: email.trim().toLowerCase() };
    },
  };
}
export interface OAuthTokenVerifierOptions {
  /** `<project url>/auth/v1` */
  issuer: string;
  /** The MCP resource URL: the only accepted `aud` (set by the access token hook, migration 023). */
  audience: string;
  jwks?: JWTVerifyGetKey;
  now?: () => Date;
}

/**
 * Verifies a Supabase OAuth access token issued to an MCP client (#34): ES256 signature from the
 * project's JWKS, exact issuer, exactly one audience equal to the MCP resource URL, expiry, a
 * subject and a client id. The result names who and which client; the rights come from the
 * cboard grant, never from the token.
 */
export function createOAuthTokenVerifier(options: OAuthTokenVerifierOptions): {
  verify(accessToken: string): Promise<{ subject: string; clientId: string }>;
} {
  const jwks =
    options.jwks ??
    createRemoteJWKSet(new URL(`${options.issuer}/.well-known/jwks.json`), {
      timeoutDuration: 5000,
      cooldownDuration: 30_000,
    });
  return {
    async verify(accessToken) {
      if (!accessToken || accessToken.length > MAX_TOKEN_LENGTH) {
        throw new SupabaseTokenError("invalid access token");
      }
      let payload: Record<string, unknown>;
      try {
        ({ payload } = await jwtVerify(accessToken, jwks, {
          algorithms: ["ES256"],
          issuer: options.issuer,
          audience: options.audience,
          requiredClaims: ["exp", "sub", "client_id"],
          clockTolerance: 30,
          ...(options.now ? { currentDate: options.now() } : {}),
        }));
      } catch {
        throw new SupabaseTokenError("invalid access token");
      }
      const { sub, client_id: clientId, aud, is_anonymous: anonymous } = payload;
      if (
        anonymous === true ||
        typeof sub !== "string" ||
        sub.length === 0 ||
        sub.length > 255 ||
        typeof clientId !== "string" ||
        clientId.length === 0 ||
        clientId.length > 255 ||
        // jose accepts a list that merely contains the audience; require exactly the resource.
        !(aud === options.audience || (Array.isArray(aud) && aud.length === 1))
      ) {
        throw new SupabaseTokenError("invalid access token");
      }
      return { subject: sub, clientId };
    },
  };
}
