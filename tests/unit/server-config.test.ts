import { describe, expect, it } from "vitest";
import pg from "pg";
import { ConfigError, parseConfig, poolConfigFor } from "@cboard/server";

const secret = "s".repeat(40);
const dbOk = "postgres://u:pw@db.example.com:5432/app?sslmode=verify-full&sslrootcert=/etc/ca.pem";
const local = {
  CBOARD_PG_RUNTIME_URL: "postgres://u:pw@127.0.0.1:5432/app",
  CBOARD_API_SESSION_SECRET: secret,
};
const hosted: Record<string, string> = {
  CBOARD_HOSTED: "1",
  CBOARD_PG_RUNTIME_URL: dbOk,
  CBOARD_API_SESSION_SECRET: secret,
  CBOARD_WEB_ORIGIN: "https://cboard.example.com",
  PORT: "10000",
  CBOARD_SUPABASE_URL: "https://ref.supabase.co",
  CBOARD_SUPABASE_PUBLISHABLE_KEY: "sb_publishable_x",
  CBOARD_SUPABASE_SECRET_KEY: "sb_secret_x",
};
const refusal = (env: Record<string, string>) => {
  try {
    parseConfig(env);
  } catch (error) {
    expect(error).toBeInstanceOf(ConfigError);
    const message = (error as Error).message;
    expect(message).not.toContain(secret);
    expect(message).not.toContain("pw@");
    expect(message).not.toContain("db.example.com");
    return message;
  }
  throw new Error("expected a refusal");
};
const without = (env: Record<string, string>, key: string) => {
  return Object.fromEntries(Object.entries(env).filter(([name]) => name !== key));
};

describe("server config, Supabase Auth (#29)", () => {
  it("is optional locally and parsed when set", () => {
    expect(parseConfig(local).supabase).toBeUndefined();
    expect(
      parseConfig({
        ...local,
        CBOARD_SUPABASE_URL: "https://ref.supabase.co/",
        CBOARD_SUPABASE_PUBLISHABLE_KEY: "pk",
      }).supabase,
    ).toEqual({ url: "https://ref.supabase.co", publishableKey: "pk", emailSignIn: false });
  });
  it("is required in hosted mode, including the secret key", () => {
    expect(parseConfig(hosted).supabase).toEqual({
      url: "https://ref.supabase.co",
      publishableKey: "sb_publishable_x",
      secretKey: "sb_secret_x",
      emailSignIn: false,
    });
    for (const name of [
      "CBOARD_SUPABASE_URL",
      "CBOARD_SUPABASE_PUBLISHABLE_KEY",
      "CBOARD_SUPABASE_SECRET_KEY",
    ]) {
      expect(() => parseConfig(without(hosted, name))).toThrow(ConfigError);
    }
  });
  it("refuses a non-https or non-origin URL, and never echoes the keys", () => {
    for (const url of ["http://ref.supabase.co", "https://ref.supabase.co/auth/v1", "nope"]) {
      expect(() => parseConfig({ ...hosted, CBOARD_SUPABASE_URL: url })).toThrow(ConfigError);
    }
    try {
      parseConfig({ ...hosted, CBOARD_SUPABASE_URL: "nope" });
    } catch (error) {
      expect((error as Error).message).not.toMatch(/sb_secret_x|sb_publishable_x/);
    }
  });
});

describe("server config, local mode", () => {
  it("keeps the loopback defaults", () => {
    const c = parseConfig(local);
    expect(c).toMatchObject({
      hosted: false,
      host: "127.0.0.1",
      port: 5394,
      secureCookies: false,
      snapshots: true,
      allowedOrigins: ["http://127.0.0.1:5393"],
    });
    expect(c.webDist).toBeUndefined();
    expect(c.mcp).toEqual({});
  });
  it("honours port, extra origins, snapshots=off and the dev mint token", () => {
    const c = parseConfig({
      ...local,
      CBOARD_API_PORT: "6000",
      CBOARD_WEB_ORIGIN: "http://localhost:1",
      CBOARD_WEB_EXTRA_ORIGINS: " https://lan:5393 ,",
      CBOARD_SNAPSHOTS: "off",
      CBOARD_API_DEV_MINT_TOKEN: "tok",
    });
    expect(c).toMatchObject({ port: 6000, snapshots: false, devMintToken: "tok" });
    expect(c.allowedOrigins).toEqual(["http://localhost:1", "https://lan:5393"]);
  });
  it("requires the database URL and a 32 byte secret, and a valid port", () => {
    expect(() => parseConfig({})).toThrow(ConfigError);
    expect(() => parseConfig({ ...local, CBOARD_API_SESSION_SECRET: "short" })).toThrow(
      ConfigError,
    );
    expect(() => parseConfig({ ...local, CBOARD_API_PORT: "0" })).toThrow(/port/i);
  });
  it("does not require TLS locally and only serves the web app when asked", () => {
    expect(parseConfig({ ...local, CBOARD_WEB_DIST: "/srv/web" }).webDist).toBe("/srv/web");
  });
  it("only CBOARD_HOSTED=1 turns hosted mode on", () => {
    expect(parseConfig({ ...local, CBOARD_HOSTED: "0" }).hosted).toBe(false);
  });
  it.each(["true", "yes", "on", "", "2"])("refuses CBOARD_HOSTED=%j", (value) => {
    expect(() => parseConfig({ ...local, CBOARD_HOSTED: value })).toThrow(/CBOARD_HOSTED/);
  });
});

describe("CBOARD_AUTH_EMAIL_SIGNIN (#44)", () => {
  it("is off unless set to 1", () => {
    expect(parseConfig(hosted).supabase?.emailSignIn).toBe(false);
    expect(parseConfig({ ...hosted, CBOARD_AUTH_EMAIL_SIGNIN: "0" }).supabase?.emailSignIn).toBe(
      false,
    );
    expect(parseConfig({ ...hosted, CBOARD_AUTH_EMAIL_SIGNIN: "1" }).supabase?.emailSignIn).toBe(
      true,
    );
  });
  it.each(["true", "yes", "on", "", "2"])("refuses CBOARD_AUTH_EMAIL_SIGNIN=%j", (value) => {
    expect(() => parseConfig({ ...hosted, CBOARD_AUTH_EMAIL_SIGNIN: value })).toThrow(
      /CBOARD_AUTH_EMAIL_SIGNIN/,
    );
  });
});

describe("server config, hosted mode", () => {
  it("binds 0.0.0.0 on PORT with secure cookies, snapshots off and static serving", () => {
    const c = parseConfig(hosted);
    expect(c).toMatchObject({
      hosted: true,
      host: "0.0.0.0",
      port: 10000,
      secureCookies: true,
      snapshots: false,
      allowedOrigins: ["https://cboard.example.com"],
      mcp: {
        allowedHosts: ["cboard.example.com"],
        allowedOriginHostnames: ["cboard.example.com"],
      },
    });
    expect(c.devMintToken).toBeUndefined();
    expect(c.webDist).toBeTruthy();
  });
  it("falls back to CBOARD_API_PORT, honours CBOARD_WEB_DIST and explicit snapshots", () => {
    const c = parseConfig({
      ...without(hosted, "PORT"),
      CBOARD_API_PORT: "7000",
      CBOARD_WEB_DIST: "/w",
      CBOARD_SNAPSHOTS: "on",
    });
    expect(c).toMatchObject({ port: 7000, webDist: "/w", snapshots: true });
  });
  it("accepts verify-ca", () => {
    const url = dbOk.replace("verify-full", "verify-ca");
    expect(() => parseConfig({ ...hosted, CBOARD_PG_RUNTIME_URL: url })).not.toThrow();
  });
  it("adds https extra origins to the origin allow-list only", () => {
    const c = parseConfig({ ...hosted, CBOARD_WEB_EXTRA_ORIGINS: "https://alt.example.com" });
    expect(c.allowedOrigins).toEqual(["https://cboard.example.com", "https://alt.example.com"]);
    expect(c.mcp.allowedOriginHostnames).toEqual(["cboard.example.com", "alt.example.com"]);
    expect(c.mcp.allowedHosts).toEqual(["cboard.example.com"]);
  });
  it("refuses the dev mint token, with any value", () => {
    expect(refusal({ ...hosted, CBOARD_API_DEV_MINT_TOKEN: "abc" })).toMatch(/DEV_MINT_TOKEN/);
    expect(refusal({ ...hosted, CBOARD_API_DEV_MINT_TOKEN: "" })).toMatch(/DEV_MINT_TOKEN/);
  });
  it.each(["disable", "allow", "prefer", "require", "bogus"])("refuses sslmode=%s", (mode) => {
    const url = `postgres://u:pw@db.example.com/app?sslmode=${mode}`;
    expect(refusal({ ...hosted, CBOARD_PG_RUNTIME_URL: url })).toMatch(/sslmode/);
  });
  it("refuses a database URL with no sslmode, or an unparseable one", () => {
    const plain = "postgres://u:pw@db.example.com/app";
    expect(refusal({ ...hosted, CBOARD_PG_RUNTIME_URL: plain })).toMatch(/sslmode/);
    expect(refusal({ ...hosted, CBOARD_PG_RUNTIME_URL: "not a url pw@" })).toMatch(
      /CBOARD_PG_RUNTIME_URL/,
    );
  });
  it("refuses secure cookies switched off", () => {
    for (const v of ["0", "false", "off"]) {
      expect(refusal({ ...hosted, CBOARD_SECURE_COOKIES: v })).toMatch(/secure cookies/i);
    }
  });
  it("refuses a short session secret", () => {
    expect(refusal({ ...hosted, CBOARD_API_SESSION_SECRET: "x".repeat(31) })).toMatch(
      /SESSION_SECRET/,
    );
  });
  it("refuses a missing, non-https or non-origin web origin", () => {
    expect(refusal(without(hosted, "CBOARD_WEB_ORIGIN"))).toMatch(/CBOARD_WEB_ORIGIN/);
    expect(refusal({ ...hosted, CBOARD_WEB_ORIGIN: "http://cboard.example.com" })).toMatch(/https/);
    expect(refusal({ ...hosted, CBOARD_WEB_ORIGIN: "https://cboard.example.com/app" })).toMatch(
      /origin/i,
    );
    expect(refusal({ ...hosted, CBOARD_WEB_EXTRA_ORIGINS: "http://evil.example" })).toMatch(
      /https/,
    );
  });
});

describe("hosted CA certificate", () => {
  const pem = "-----BEGIN CERTIFICATE-----\nMIIBfake\n-----END CERTIFICATE-----\n";
  const dbUrl = "postgres://u:pw@db.example.com:5432/app?sslmode=verify-full";
  const base = { ...hosted, CBOARD_PG_RUNTIME_URL: dbUrl };
  it("refuses hosted mode with neither CBOARD_PG_CA_CERT nor sslrootcert", () => {
    expect(refusal(base)).toMatch(/CBOARD_PG_CA_CERT/);
  });
  it("accepts sslrootcert in the URL and leaves the connection string alone", () => {
    const c = parseConfig(hosted);
    expect(c.caCert).toBeUndefined();
    expect(poolConfigFor(c)).toEqual({ connectionString: hosted["CBOARD_PG_RUNTIME_URL"] });
  });
  it("refuses a CA value that is not a PEM certificate", () => {
    expect(refusal({ ...base, CBOARD_PG_CA_CERT: "not a cert" })).toMatch(/PEM/);
  });
  it("accepts the PEM and builds an explicit verified ssl config for verify-full", () => {
    const pool = poolConfigFor(parseConfig({ ...base, CBOARD_PG_CA_CERT: pem }));
    expect(pool.ssl).toEqual({ ca: pem.trim(), rejectUnauthorized: true });
    expect(pool.connectionString).not.toMatch(/ssl/);
  });
  it("accepts literal \\n escapes", () => {
    const flat = pem.trim().replaceAll("\n", "\\n");
    expect(parseConfig({ ...base, CBOARD_PG_CA_CERT: flat }).caCert).toBe(pem.trim());
  });
  it("skips the server name check for verify-ca only", () => {
    const url = dbUrl.replace("verify-full", "verify-ca");
    const ca = parseConfig({ ...base, CBOARD_PG_RUNTIME_URL: url, CBOARD_PG_CA_CERT: pem });
    const ssl = poolConfigFor(ca).ssl as {
      checkServerIdentity?: () => unknown;
      rejectUnauthorized: boolean;
    };
    expect(ssl.rejectUnauthorized).toBe(true);
    expect(ssl.checkServerIdentity?.()).toBeUndefined();
    const full = poolConfigFor(parseConfig({ ...base, CBOARD_PG_CA_CERT: pem }));
    expect(full.ssl).not.toHaveProperty("checkServerIdentity");
  });
  it("strips every ssl parameter so pg-connection-string cannot override the ssl object", () => {
    const url =
      "postgres://u:pw@db.example.com/app?sslmode=verify-full&sslrootcert=/x.pem&sslcert=/c&sslkey=/k&application_name=cboard";
    const pool = poolConfigFor(
      parseConfig({ ...base, CBOARD_PG_RUNTIME_URL: url, CBOARD_PG_CA_CERT: pem }),
    );
    expect(pool.connectionString).toBe(
      "postgres://u:pw@db.example.com/app?application_name=cboard",
    );
    // pg merges the parsed connection string over the config; the real client must keep our ssl.
    const client = new pg.Client(pool) as unknown as { connectionParameters: { ssl: unknown } };
    const params = client.connectionParameters;
    expect(params.ssl).toMatchObject({ ca: pem.trim(), rejectUnauthorized: true });
  });
  it("never puts the PEM in an error", () => {
    const text = refusal({ ...base, CBOARD_PG_CA_CERT: "BEGIN-secret-body" });
    expect(text).not.toContain("secret-body");
  });
});

describe("server config, limits and proxy trust (#35)", () => {
  it("local mode has no rate limits and ignores forwarded headers", () => {
    const config = parseConfig(local);
    expect(config.rateLimits).toBeUndefined();
    expect(config.trustProxy).toBe("none");
  });
  it("hosted mode has default limits, a global sign-in ceiling and trusts Cloudflare", () => {
    const config = parseConfig(hosted);
    expect(config.trustProxy).toBe("cloudflare");
    expect(config.rateLimits?.auth?.ip).toEqual({ limit: 20, windowMs: 60_000 });
    expect(config.rateLimits?.auth?.global).toEqual({ limit: 300, windowMs: 60_000 });
    expect(config.rateLimits?.mcp?.principal?.limit).toBeGreaterThan(0);
    expect(config.rateLimits?.mcp_public?.ip).toEqual({ limit: 60, windowMs: 60_000 });
    expect(config.rateLimits?.graph_public?.ip).toEqual({ limit: 120, windowMs: 60_000 });
  });
  it("accepts overrides", () => {
    const config = parseConfig({
      ...hosted,
      CBOARD_RATE_LIMIT_AUTH_IP: " 5 ",
      CBOARD_RATE_LIMIT_AUTH_GLOBAL: "50",
      CBOARD_RATE_LIMIT_UPLOAD_PRINCIPAL: "0",
      CBOARD_RATE_LIMIT_GRAPH_PUBLIC_IP: "7",
    });
    expect(config.rateLimits?.graph_public?.ip?.limit).toBe(7);
    expect(config.rateLimits?.auth?.ip?.limit).toBe(5);
    expect(config.rateLimits?.auth?.global?.limit).toBe(50);
    expect(config.rateLimits?.upload?.principal).toBeUndefined();
  });
  it.each([
    ["0", "none"],
    ["off", "none"],
    ["cloudflare", "cloudflare"],
    [" Cloudflare ", "cloudflare"],
    ["3", 3],
  ])("CBOARD_TRUST_PROXY=%j", (value, expected) => {
    expect(parseConfig({ ...hosted, CBOARD_TRUST_PROXY: value }).trustProxy).toBe(expected);
  });
  it.each(["x", "-1", "1e1", "0x2", "2.5", "11", "3 hops"])(
    "refuses CBOARD_TRUST_PROXY=%j, naming only the variable",
    (value) => {
      expect(refusal({ ...hosted, CBOARD_TRUST_PROXY: value })).toContain("CBOARD_TRUST_PROXY");
    },
  );
  it.each(["-1", "1e3", "0x10", "5.5", "ten", "10 20"])(
    "refuses a rate limit of %j, naming only the variable",
    (value) => {
      const message = refusal({ ...hosted, CBOARD_RATE_LIMIT_MCP_IP: value });
      expect(message).toContain("CBOARD_RATE_LIMIT_MCP_IP");
    },
  );
});
