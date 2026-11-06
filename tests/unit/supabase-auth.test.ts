import { createSupabaseVerifier, SupabaseTokenError } from "@cboard/api";
import { SignJWT, createLocalJWKSet, exportJWK, generateKeyPair, type JWK } from "jose";
import { beforeAll, describe, expect, it } from "vitest";

const ISSUER = "https://project.supabase.co/auth/v1";
const NOW = new Date("2026-11-06T12:00:00Z");
const nowSeconds = Math.floor(NOW.getTime() / 1000);

let signingKey: CryptoKey;
let otherKey: CryptoKey;
let jwk: JWK;

beforeAll(async () => {
  const pair = await generateKeyPair("ES256", { extractable: true });
  signingKey = pair.privateKey;
  jwk = { ...(await exportJWK(pair.publicKey)), kid: "k1", alg: "ES256", use: "sig" };
  otherKey = (await generateKeyPair("ES256")).privateKey;
});

const verifier = () =>
  createSupabaseVerifier({
    issuer: ISSUER,
    jwks: createLocalJWKSet({ keys: [jwk] }),
    now: () => NOW,
  });

interface Overrides {
  claims?: Record<string, unknown>;
  key?: CryptoKey;
  kid?: string;
  iss?: string;
  aud?: string;
  exp?: number;
  omit?: string[];
}

async function token(o: Overrides = {}): Promise<string> {
  const base: Record<string, unknown> = {
    sub: "5b1a8f2e-0000-4000-8000-000000000001",
    email: "Ada@Example.com",
    role: "authenticated",
    is_anonymous: false,
    ...o.claims,
  };
  const claims = Object.fromEntries(
    Object.entries(base).filter(([name]) => !(o.omit ?? []).includes(name)),
  );
  return new SignJWT(claims)
    .setProtectedHeader({ alg: "ES256", kid: o.kid ?? "k1" })
    .setIssuer(o.iss ?? ISSUER)
    .setAudience(o.aud ?? "authenticated")
    .setIssuedAt(nowSeconds - 60)
    .setExpirationTime(o.exp ?? nowSeconds + 3600)
    .sign(o.key ?? signingKey);
}

async function rejects(jwt: string) {
  await expect(verifier().verify(jwt)).rejects.toBeInstanceOf(SupabaseTokenError);
}

describe("Supabase access token verification", () => {
  it("accepts a valid token and lowercases the email", async () => {
    await expect(verifier().verify(await token())).resolves.toEqual({
      subject: "5b1a8f2e-0000-4000-8000-000000000001",
      email: "ada@example.com",
    });
  });

  it("rejects a token signed by another key", async () => {
    await rejects(await token({ key: otherKey }));
  });

  it("rejects the wrong issuer", async () => {
    await rejects(await token({ iss: "https://evil.supabase.co/auth/v1" }));
  });

  it("rejects the wrong audience", async () => {
    await rejects(await token({ aud: "anon" }));
  });

  it("rejects an expired token", async () => {
    await rejects(await token({ exp: nowSeconds - 120 }));
  });

  it("rejects an unknown key id", async () => {
    await rejects(await token({ kid: "other" }));
  });

  it("rejects missing sub or email", async () => {
    await rejects(await token({ omit: ["sub"] }));
    await rejects(await token({ omit: ["email"] }));
    await rejects(await token({ claims: { email: "" } }));
  });

  it("rejects anonymous users", async () => {
    await rejects(await token({ claims: { is_anonymous: true } }));
  });

  it("rejects HS256 and unsigned tokens", async () => {
    const secret = new TextEncoder().encode("x".repeat(32));
    const hs = await new SignJWT({ sub: "s", email: "a@b.c" })
      .setProtectedHeader({ alg: "HS256", kid: "k1" })
      .setIssuer(ISSUER)
      .setAudience("authenticated")
      .setExpirationTime(nowSeconds + 3600)
      .sign(secret);
    await rejects(hs);
    const [, payload] = (await token()).split(".");
    await rejects(`${Buffer.from('{"alg":"none"}').toString("base64url")}.${payload ?? ""}.`);
  });

  it("rejects garbage", async () => {
    await rejects("not-a-jwt");
    await rejects("");
  });
});
