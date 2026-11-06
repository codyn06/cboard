import { describe, expect, it } from "vitest";
import { ConfigError, parseConfig } from "@cboard/server";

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
