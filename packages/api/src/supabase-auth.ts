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
