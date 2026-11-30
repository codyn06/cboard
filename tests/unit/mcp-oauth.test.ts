import { createServer, type Server } from "node:http";
import type { AddressInfo } from "node:net";
import { createGraphHandler } from "@cboard/mcp";
import { createOAuthTokenVerifier, createSupabaseVerifier, SupabaseTokenError } from "@cboard/api";
import { ConfigError, parseConfig } from "@cboard/server";
import { SignJWT, createLocalJWKSet, exportJWK, generateKeyPair, type JWK } from "jose";
import pg from "pg";
import { afterAll, beforeAll, describe, expect, it } from "vitest";

// #34: the OAuth access token check, the protected-resource metadata and the flag's config.
const ISSUER = "https://project.supabase.co/auth/v1";
const RESOURCE = "https://cboard.example.com/mcp";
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

const jwks = () => createLocalJWKSet({ keys: [jwk] });
const verifier = () =>
  createOAuthTokenVerifier({ issuer: ISSUER, audience: RESOURCE, jwks: jwks(), now: () => NOW });

interface Overrides {
  claims?: Record<string, unknown>;
  omit?: string[];
  key?: CryptoKey;
  iss?: string;
  aud?: string | string[];
  exp?: number;
}
async function token(o: Overrides = {}): Promise<string> {
  const base: Record<string, unknown> = {
    sub: "5b1a8f2e-0000-4000-8000-000000000001",
    client_id: "c6c5a0f0-0000-4000-8000-000000000002",
    role: "authenticated",
    session_id: "s1",
    ...o.claims,
  };
  const claims = Object.fromEntries(
    Object.entries(base).filter(([name]) => !(o.omit ?? []).includes(name)),
  );
  return new SignJWT(claims)
    .setProtectedHeader({ alg: "ES256", kid: "k1" })
    .setIssuer(o.iss ?? ISSUER)
    .setAudience(o.aud ?? RESOURCE)
    .setIssuedAt(nowSeconds - 60)
    .setExpirationTime(o.exp ?? nowSeconds + 3600)
    .sign(o.key ?? signingKey);
}
const rejects = async (jwt: string) => {
  await expect(verifier().verify(jwt)).rejects.toBeInstanceOf(SupabaseTokenError);
};

describe("OAuth access token verifier", () => {
  it("accepts a token for the MCP audience and names the user and client", async () => {
    expect(await verifier().verify(await token())).toEqual({
      subject: "5b1a8f2e-0000-4000-8000-000000000001",
      clientId: "c6c5a0f0-0000-4000-8000-000000000002",
    });
  });
  it("rejects the default audience, another audience and an audience list", async () => {
    await rejects(await token({ aud: "authenticated" }));
    await rejects(await token({ aud: "https://other.example.com/mcp" }));
    await rejects(await token({ aud: [RESOURCE, "authenticated"] }));
  });
  it("rejects another issuer, an expired token and a bad signature", async () => {
    await rejects(await token({ iss: "https://evil.supabase.co/auth/v1" }));
    await rejects(await token({ exp: nowSeconds - 3600 }));
    await rejects(await token({ key: otherKey }));
  });
  it("rejects a token without client_id, sub or exp, and malformed values", async () => {
    await rejects(await token({ omit: ["client_id"] }));
    await rejects(await token({ omit: ["sub"] }));
    await rejects(await token({ claims: { client_id: "" } }));
    await rejects(await token({ claims: { client_id: 7 } }));
    await rejects(await token({ claims: { is_anonymous: true } }));
    await rejects("not.a.jwt");
    await rejects("");
  });
  it("rejects HS256 and unsigned (alg none) tokens", async () => {
    const claims = {
      sub: "5b1a8f2e-0000-4000-8000-000000000001",
      client_id: "c1",
      iss: ISSUER,
      aud: RESOURCE,
      exp: nowSeconds + 3600,
    };
    const hs = await new SignJWT(claims)
      .setProtectedHeader({ alg: "HS256", kid: "k1" })
      .sign(new TextEncoder().encode("s".repeat(32)));
    await rejects(hs);
    const b64 = (o: unknown) => Buffer.from(JSON.stringify(o)).toString("base64url");
    await rejects(`${b64({ alg: "none", typ: "JWT" })}.${b64(claims)}.`);
    await rejects(`${b64({ alg: "none", typ: "JWT" })}.${b64(claims)}.x`);
  });
  it("a token issued to an OAuth client can never start a web session", async () => {
    const session = createSupabaseVerifier({ issuer: ISSUER, jwks: jwks(), now: () => NOW });
    const asClient = await token({ aud: "authenticated", claims: { email: "a@example.com" } });
    await expect(session.verify(asClient)).rejects.toBeInstanceOf(SupabaseTokenError);
  });
});

describe("protected-resource metadata and challenge", () => {
  let server: Server;
  let base: string;
  let plain: Server;
  let plainBase: string;
  const pool = new pg.Pool(); // none of these requests reaches the database
  const listen = async (handler: ReturnType<typeof createGraphHandler>) => {
    const s = createServer((req, res) => {
      void handler(req, res).then((done) => {
        if (!done) res.writeHead(404).end();
      });
    });
    await new Promise<void>((r) => s.listen(0, "127.0.0.1", r));
    return { s, url: `http://127.0.0.1:${String((s.address() as AddressInfo).port)}` };
  };
  beforeAll(async () => {
    const secret = "s".repeat(40);
    const on = await listen(
      createGraphHandler({
        pool,
        sessionSecret: secret,
        oauth: { verifier: verifier(), resource: RESOURCE, issuer: ISSUER },
      }),
    );
    server = on.s;
    base = on.url;
    const off = await listen(createGraphHandler({ pool, sessionSecret: secret }));
    plain = off.s;
    plainBase = off.url;
  });
  afterAll(() => {
    server.close();
    plain.close();
  });

  it("serves the document at both well-known paths", async () => {
    for (const path of [
      "/.well-known/oauth-protected-resource",
      "/.well-known/oauth-protected-resource/mcp",
    ]) {
      const res = await fetch(base + path);
      expect(res.status).toBe(200);
      expect(res.headers.get("content-type")).toContain("application/json");
      expect(await res.json()).toEqual({
        resource: RESOURCE,
        authorization_servers: [ISSUER],
        bearer_methods_supported: ["header"],
      });
    }
    expect((await fetch(base + "/.well-known/oauth-protected-resource/other")).status).toBe(404);
    expect(
      (await fetch(base + "/.well-known/oauth-protected-resource", { method: "POST" })).status,
    ).toBe(404);
  });

  it("answers the CORS preflight on the well-known paths", async () => {
    for (const path of [
      "/.well-known/oauth-protected-resource",
      "/.well-known/oauth-protected-resource/mcp",
    ]) {
      const res = await fetch(base + path, {
        method: "OPTIONS",
        headers: { origin: "https://client.example.com", "access-control-request-method": "GET" },
      });
      expect(res.status).toBe(204);
      expect(res.headers.get("access-control-allow-origin")).toBe("*");
      expect(res.headers.get("access-control-allow-methods")).toContain("GET");
    }
    expect(
      (await fetch(plainBase + "/.well-known/oauth-protected-resource", { method: "OPTIONS" }))
        .status,
    ).toBe(404);
  });

  it("points a 401 from /mcp at the metadata", async () => {
    const res = await fetch(base + "/mcp", {
      method: "POST",
      headers: { authorization: "Bearer not-a-token", "content-type": "application/json" },
      body: "{}",
    });
    expect(res.status).toBe(401);
    expect(res.headers.get("www-authenticate")).toBe(
      'Bearer realm="cboard", resource_metadata="https://cboard.example.com/.well-known/oauth-protected-resource/mcp", error="invalid_token"',
    );
    // A request without credentials is only told where to start (RFC 6750 3.1: no error code).
    const bare = await fetch(base + "/v1/graph/whoami");
    expect(bare.status).toBe(401);
    expect(bare.headers.get("www-authenticate")).toBe(
      'Bearer realm="cboard", resource_metadata="https://cboard.example.com/.well-known/oauth-protected-resource/mcp"',
    );
  });

  it("serves a per-project document and names it in the challenge on /mcp/p/<id>", async () => {
    const id = "0196c0de-0000-7000-8000-000000000001";
    const res = await fetch(`${base}/.well-known/oauth-protected-resource/mcp/p/${id}`);
    expect(res.status).toBe(200);
    expect(await res.json()).toEqual({
      resource: `${RESOURCE}/p/${id}`,
      authorization_servers: [ISSUER],
      bearer_methods_supported: ["header"],
    });
    const preflight = await fetch(`${base}/.well-known/oauth-protected-resource/mcp/p/${id}`, {
      method: "OPTIONS",
    });
    expect(preflight.status).toBe(204);
    const challenge = await fetch(`${base}/mcp/p/${id}`, {
      method: "POST",
      headers: { authorization: "Bearer not-a-token", "content-type": "application/json" },
      body: "{}",
    });
    expect(challenge.status).toBe(401);
    expect(challenge.headers.get("www-authenticate")).toBe(
      `Bearer realm="cboard", resource_metadata="https://cboard.example.com/.well-known/oauth-protected-resource/mcp/p/${id}", error="invalid_token"`,
    );
    // No Authorization header at all: sign in first, with no error code (RFC 6750 3.1).
    const bare = await fetch(`${base}/mcp/p/${id}`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "initialize", params: {} }),
    });
    expect(bare.status).toBe(401);
    expect(bare.headers.get("www-authenticate")).toBe(
      `Bearer realm="cboard", resource_metadata="https://cboard.example.com/.well-known/oauth-protected-resource/mcp/p/${id}"`,
    );
  });

  it("answers 404 for a project path that is not a UUID, and with the flag off", async () => {
    for (const bad of ["not-a-uuid", "0196c0de-0000-7000-8000-00000000000", "x/y"]) {
      expect((await fetch(`${base}/mcp/p/${bad}`, { method: "POST" })).status).toBe(404);
      expect(
        (await fetch(`${base}/.well-known/oauth-protected-resource/mcp/p/${bad}`)).status,
      ).toBe(404);
    }
    expect(
      (
        await fetch(
          `${plainBase}/.well-known/oauth-protected-resource/mcp/p/0196c0de-0000-7000-8000-000000000001`,
        )
      ).status,
    ).toBe(404);
  });

  it("with the flag off there is no metadata route and the challenge is unchanged", async () => {
    expect((await fetch(plainBase + "/.well-known/oauth-protected-resource")).status).toBe(404);
    expect((await fetch(plainBase + "/.well-known/oauth-protected-resource/mcp")).status).toBe(404);
    const res = await fetch(plainBase + "/mcp", {
      method: "POST",
      headers: { authorization: "Bearer a.b.c", "content-type": "application/json" },
      body: "{}",
    });
    expect(res.status).toBe(401);
    expect(res.headers.get("www-authenticate")).toBe('Bearer realm="cboard"');
  });
});

describe("server config, MCP OAuth (#34)", () => {
  const secret = "s".repeat(40);
  const hosted: Record<string, string> = {
    CBOARD_HOSTED: "1",
    CBOARD_PG_RUNTIME_URL:
      "postgres://u:pw@db.example.com:5432/app?sslmode=verify-full&sslrootcert=/etc/ca.pem",
    CBOARD_API_SESSION_SECRET: secret,
    CBOARD_WEB_ORIGIN: "https://cboard.example.com",
    CBOARD_SUPABASE_URL: "https://ref.supabase.co",
    CBOARD_SUPABASE_PUBLISHABLE_KEY: "sb_publishable_x",
    CBOARD_SUPABASE_SECRET_KEY: "sb_secret_x",
  };
  const message = (env: Record<string, string>) => {
    try {
      parseConfig(env);
    } catch (error) {
      expect(error).toBeInstanceOf(ConfigError);
      return (error as Error).message;
    }
    throw new Error("expected a refusal");
  };

  it("is off by default and when 0", () => {
    expect(parseConfig(hosted).mcpOAuth).toBeUndefined();
    expect(parseConfig({ ...hosted, CBOARD_MCP_OAUTH: "0" }).mcpOAuth).toBeUndefined();
  });
  it("defaults the resource to the public origin plus /mcp", () => {
    expect(parseConfig({ ...hosted, CBOARD_MCP_OAUTH: "1" }).mcpOAuth).toEqual({
      resource: "https://cboard.example.com/mcp",
    });
  });
  it("refuses a bad flag, a missing Supabase config and a foreign or odd resource", () => {
    expect(message({ ...hosted, CBOARD_MCP_OAUTH: "yes" })).toContain("CBOARD_MCP_OAUTH");
    expect(
      message({
        CBOARD_PG_RUNTIME_URL: "postgres://u:pw@127.0.0.1:5432/app",
        CBOARD_API_SESSION_SECRET: secret,
        CBOARD_MCP_OAUTH: "1",
      }),
    ).toContain("CBOARD_SUPABASE_URL");
    for (const resource of [
      "https://evil.example.com/mcp",
      "https://cboard.example.com/mcp/",
      "https://cboard.example.com/other",
      "https://cboard.example.com/mcp?x=1",
      "not a url",
    ]) {
      expect(
        message({ ...hosted, CBOARD_MCP_OAUTH: "1", CBOARD_MCP_RESOURCE: resource }),
      ).toContain("CBOARD_MCP_RESOURCE");
    }
  });
});
