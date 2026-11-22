import { describe, expect, it } from "vitest";
import type { IncomingMessage, ServerResponse } from "node:http";
import {
  DEFAULT_RATE_LIMITS,
  RateLimiter,
  clientIp,
  createRequestLimiter,
  limitBucket,
  limiterAddress,
  principalKey,
  proxyShape,
} from "@cboard/server";
import { mintSession, sessionKeyFrom } from "@cboard/api";

const req = (headers: Record<string, string | string[]>, remoteAddress: string | undefined) => ({
  headers,
  socket: { remoteAddress },
});

describe("clientIp", () => {
  const cf = { "cf-connecting-ip": "81.97.145.24", "x-forwarded-for": "6.6.6.6, 1.1.1.1" };
  it("uses the socket address when no proxy is trusted, ignoring every forwarded header", () => {
    expect(clientIp(req(cf, "9.9.9.9"), "none")).toBe("9.9.9.9");
    expect(clientIp(req(cf, "9.9.9.9"), 0)).toBe("9.9.9.9");
  });
  it("cloudflare mode reads CF-Connecting-IP only, and only if it is an IP", () => {
    expect(clientIp(req(cf, "10.226.0.1"), "cloudflare")).toBe("81.97.145.24");
    expect(clientIp(req({ "cf-connecting-ip": "2001:db8::1" }, "x"), "cloudflare")).toBe(
      "2001:db8::1",
    );
    expect(clientIp(req({ "cf-connecting-ip": "not-an-ip" }, "9.9.9.9"), "cloudflare")).toBe(
      "9.9.9.9",
    );
    expect(clientIp(req({ "cf-connecting-ip": "a".repeat(500) }, "9.9.9.9"), "cloudflare")).toBe(
      "9.9.9.9",
    );
    expect(clientIp(req({ "x-forwarded-for": "1.1.1.1" }, "9.9.9.9"), "cloudflare")).toBe(
      "9.9.9.9",
    );
    expect(
      clientIp(req({ "cf-connecting-ip": ["1.1.1.1", "2.2.2.2"] }, "9.9.9.9"), "cloudflare"),
    ).toBe("9.9.9.9");
  });
  it("hop mode counts from the right, so client-prepended entries are ignored", () => {
    // client-chosen "6.6.6.6", then the real client, a Cloudflare edge, the Render hop.
    const xff = "6.6.6.6, 81.97.145.24, 172.71.195.123, 10.226.90.65";
    expect(clientIp(req({ "x-forwarded-for": xff }, "10.226.0.1"), 3)).toBe("81.97.145.24");
  });
  it("hop mode joins repeated lines and tolerates spaces", () => {
    expect(clientIp(req({ "x-forwarded-for": ["5.5.5.5,", " 7.7.7.7"] }, "x"), 2)).toBe("5.5.5.5");
  });
  it("hop mode falls back to the socket when the header is missing, short or not an IP", () => {
    expect(clientIp(req({}, "9.9.9.9"), 3)).toBe("9.9.9.9");
    expect(clientIp(req({ "x-forwarded-for": "1.1.1.1, 2.2.2.2" }, "9.9.9.9"), 3)).toBe("9.9.9.9");
    expect(clientIp(req({ "x-forwarded-for": "evil, 2.2.2.2" }, "9.9.9.9"), 2)).toBe("9.9.9.9");
    expect(clientIp(req({}, undefined), "none")).toBe("unknown");
  });
});

describe("proxyShape", () => {
  it("reports counts and flags, never addresses", () => {
    const shape = proxyShape(
      req(
        {
          "x-forwarded-for": "81.97.145.24, 172.71.1.1, 10.1.1.1",
          "cf-connecting-ip": "81.97.145.24",
        },
        "10.226.0.1",
      ),
    );
    expect(shape).toEqual({
      xffEntries: 3,
      cfConnectingIp: true,
      trueClientIp: false,
      socketPrivate: true,
    });
    expect(proxyShape(req({}, "8.8.8.8")).socketPrivate).toBe(false);
  });
});

describe("RateLimiter", () => {
  it("allows up to the limit per window, then reports retry-after, then resets", () => {
    let now = 1_000_000;
    const limiter = new RateLimiter({ now: () => now });
    const rule = { limit: 2, windowMs: 60_000 };
    expect(limiter.hit("a", rule).allowed).toBe(true);
    expect(limiter.hit("a", rule).allowed).toBe(true);
    now += 10_000;
    const denied = limiter.hit("a", rule);
    expect(denied.allowed).toBe(false);
    expect(denied.retryAfterSeconds).toBe(50);
    expect(limiter.hit("b", rule).allowed).toBe(true);
    now += 50_000;
    expect(limiter.hit("a", rule).allowed).toBe(true);
  });
  it("keeps memory bounded by evicting stale and then oldest keys", () => {
    let now = 0;
    const limiter = new RateLimiter({ now: () => now, maxKeys: 100 });
    const rule = { limit: 5, windowMs: 1000 };
    for (let i = 0; i < 100; i++) limiter.hit(`k${String(i)}`, rule);
    now += 2000;
    limiter.hit("fresh", rule);
    expect(limiter.size).toBeLessThanOrEqual(2);
    for (let i = 0; i < 1000; i++) limiter.hit(`z${String(i)}`, rule);
    expect(limiter.size).toBeLessThanOrEqual(100);
    // A full map of live windows is cut to 80-90% at once, not swept again on every new key.
    expect(limiter.size).toBeGreaterThan(70);
  });
});

describe("limitBucket and principalKey", () => {
  const id = "019a4000-0000-7000-8000-000000000011";
  it("classifies the limited routes", () => {
    expect(limitBucket("POST", "/v1/auth/session")).toBe("auth");
    expect(limitBucket("GET", "/v1/auth/session")).toBeUndefined();
    expect(limitBucket("POST", "/mcp")).toBe("mcp");
    expect(limitBucket("POST", `/v1/graph/projects/${id}/contributions`)).toBe("contributions");
    expect(limitBucket("PUT", `/v1/boards/${id}/files/abc`)).toBe("upload");
    expect(limitBucket("POST", `/v1/workspaces/${id}/ingest/upload`)).toBe("upload");
    expect(limitBucket("POST", `/v1/workspaces/${id}/ingest/url`)).toBe("upload");
    expect(limitBucket("GET", "/v1/graph/projects")).toBeUndefined();
    expect(limitBucket("GET", "/healthz")).toBeUndefined();
  });
  it("derives an opaque key from a bearer token or the session cookie", () => {
    const bearer = principalKey({ authorization: "Bearer secret-token" });
    const cookie = principalKey({ cookie: "a=1; cboard_session=secret-cookie; b=2" });
    expect(bearer).toMatch(/^[0-9a-f]{32}$/);
    expect(cookie).toMatch(/^[0-9a-f]{32}$/);
    expect(bearer).not.toContain("secret");
    expect(principalKey({ authorization: "Bearer secret-token" })).toBe(bearer);
    expect(principalKey({})).toBeUndefined();
  });
});

describe("route credential consistency", () => {
  it("uses the same upload session despite irrelevant bearer headers or cookie whitespace", () => {
    const expected = principalKey({ cookie: "cboard_session=valid-session" }, true);
    expect(expected).toBeDefined();
    for (const token of ["first", "second"]) {
      expect(
        principalKey(
          { cookie: " cboard_session = valid-session ; other=x", authorization: "Bearer " + token },
          true,
        ),
      ).toBe(expected);
    }
    expect(principalKey({ authorization: "Bearer ignored" }, true)).toBeUndefined();
    expect(
      principalKey({ cookie: "cboard_session=valid-session", authorization: "Bearer real-token" }),
    ).toBe(principalKey({ authorization: "Bearer real-token" }));
  });
});

describe("limiterAddress (IPv6 /64 grouping)", () => {
  it.each([
    ["1.2.3.4", "1.2.3.4"],
    ["::ffff:1.2.3.4", "1.2.3.4"],
    ["::FFFF:102:304", "1.2.3.4"],
    ["::1", "0:0:0:0::/64"],
    ["2001:db8::1", "2001:db8:0:0::/64"],
    ["2001:db8:1:2::9", "2001:db8:1:2::/64"],
    ["2001:0db8:0001:0002:aaaa:bbbb:cccc:dddd", "2001:db8:1:2::/64"],
    ["2001:DB8:1:2:ffff:ffff:ffff:ffff", "2001:db8:1:2::/64"],
    ["fe80::1%eth0", "fe80:0:0:0::/64"],
    ["unknown", "unknown"],
  ])("%s -> %s", (input, expected) => {
    expect(limiterAddress(input)).toBe(expected);
  });
  it("puts addresses of one /64 in the same bucket and others apart", () => {
    expect(limiterAddress("2001:db8:1:2::1")).toBe(limiterAddress("2001:db8:1:2:1:2:3:4"));
    expect(limiterAddress("2001:db8:1:2::1")).not.toBe(limiterAddress("2001:db8:1:3::1"));
  });
});

describe("tokenless graph read limit (#193)", () => {
  function get(
    limiter: ReturnType<typeof createRequestLimiter>,
    headers: Record<string, string>,
    ip = "1.1.1.1",
    url = "/v1/graph/projects",
  ) {
    let status = 0;
    let body = "";
    const res = {
      writeHead(code: number) {
        status = code;
        return this;
      },
      end(text: string) {
        body = text;
        return this;
      },
    } as unknown as ServerResponse;
    const req = {
      method: "GET",
      url,
      headers,
      socket: { remoteAddress: ip },
    } as unknown as IncomingMessage;
    return { limited: limiter(req, res), status, body };
  }
  const make = () =>
    createRequestLimiter({
      config: DEFAULT_RATE_LIMITS,
      trust: "none",
      now: () => 0,
      log: () => undefined,
    });

  it("allows 120 a minute per address, then 429 RATE_LIMITED", () => {
    const limiter = make();
    for (let i = 0; i < 120; i++) expect(get(limiter, {}).limited).toBe(false);
    expect(get(limiter, {})).toMatchObject({
      limited: true,
      status: 429,
      body: '{"error":"RATE_LIMITED"}',
    });
    expect(get(limiter, {}, "2.2.2.2").limited).toBe(false);
  });

  const SECRET = "x".repeat(32);
  const withSessions = () =>
    createRequestLimiter({
      config: DEFAULT_RATE_LIMITS,
      trust: "none",
      now: () => Date.UTC(2026, 10, 22),
      log: () => undefined,
      sessionSecret: SECRET,
    });

  it("does not limit requests with a bearer token or a valid session", () => {
    const limiter = withSessions();
    const session = mintSession(
      sessionKeyFrom(SECRET),
      "01a203cc-cca3-708a-8246-6237182742fa" as Parameters<typeof mintSession>[1],
      {
        now: new Date(Date.UTC(2026, 10, 22)),
      },
    ).cookieValue;
    for (let i = 0; i < 130; i++) {
      expect(get(limiter, { authorization: "Bearer cbp_x" }).limited).toBe(false);
      expect(get(limiter, { cookie: "cboard_session=" + session }).limited).toBe(false);
    }
    expect(get(limiter, {}).limited).toBe(false);
  });

  it("counts a forged session cookie as anonymous", () => {
    const limiter = withSessions();
    for (let i = 0; i < 120; i++)
      expect(get(limiter, { cookie: "cboard_session=abc" }).limited).toBe(false);
    expect(get(limiter, { cookie: "cboard_session=abc" }).limited).toBe(true);
  });

  it("only covers /v1/graph/ reads", () => {
    const limiter = make();
    for (let i = 0; i < 130; i++)
      expect(get(limiter, {}, "1.1.1.1", "/v1/boards").limited).toBe(false);
  });

  it("groups one IPv6 /64 into one allowance", () => {
    const limiter = make();
    for (let i = 0; i < 120; i++) get(limiter, {}, `2001:db8:1:2::${i.toString(16)}`);
    expect(get(limiter, {}, "2001:db8:1:2:9::1").limited).toBe(true);
    expect(get(limiter, {}, "2001:db8:1:3::1").limited).toBe(false);
  });
});

describe("tokenless MCP limit (#193)", () => {
  function call(
    limiter: ReturnType<typeof createRequestLimiter>,
    headers: Record<string, string>,
    ip = "1.1.1.1",
  ) {
    let status = 0;
    let retryAfter: string | undefined;
    const res = {
      writeHead(code: number, h: Record<string, string>) {
        status = code;
        retryAfter = h["retry-after"];
        return this;
      },
      end() {
        return this;
      },
    } as unknown as ServerResponse;
    const req = {
      method: "POST",
      url: "/mcp",
      headers,
      socket: { remoteAddress: ip },
    } as unknown as IncomingMessage;
    const limited = limiter(req, res);
    return { limited, status, retryAfter };
  }

  it("allows 60 tokenless calls a minute per address, then 429 with Retry-After, then resets", () => {
    let t = 0;
    const limiter = createRequestLimiter({
      config: DEFAULT_RATE_LIMITS,
      trust: "none",
      now: () => t,
      log: () => undefined,
    });
    for (let i = 0; i < 60; i++) expect(call(limiter, {}).limited).toBe(false);
    const over = call(limiter, {});
    expect(over).toMatchObject({ limited: true, status: 429 });
    expect(Number(over.retryAfter)).toBeGreaterThan(0);
    // Another address has its own allowance.
    expect(call(limiter, {}, "2.2.2.2").limited).toBe(false);
    t = 60_001;
    expect(call(limiter, {}).limited).toBe(false);
  });

  it("does not spend the tokenless allowance on calls that present a token", () => {
    const limiter = createRequestLimiter({
      config: DEFAULT_RATE_LIMITS,
      trust: "none",
      now: () => 0,
      log: () => undefined,
    });
    for (let i = 0; i < 100; i++)
      expect(call(limiter, { authorization: "Bearer cbp_x" }).limited).toBe(false);
    expect(call(limiter, {}).limited).toBe(false);
  });
});
