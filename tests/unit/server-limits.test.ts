import { describe, expect, it } from "vitest";
import { RateLimiter, clientIp, limitBucket, principalKey } from "@cboard/server";

const req = (headers: Record<string, string | string[]>, remoteAddress: string | undefined) => ({
  headers,
  socket: { remoteAddress },
});

describe("clientIp", () => {
  it("uses the socket address when no proxy is trusted, ignoring X-Forwarded-For", () => {
    expect(clientIp(req({ "x-forwarded-for": "1.1.1.1" }, "9.9.9.9"), 0)).toBe("9.9.9.9");
  });
  it("counts trusted hops from the right, so client-prepended entries are ignored", () => {
    // client-chosen "6.6.6.6", then the real client, a Cloudflare edge, the Render hop.
    const xff = "6.6.6.6, 81.97.145.24, 172.71.195.123, 10.226.90.65";
    expect(clientIp(req({ "x-forwarded-for": xff }, "10.226.0.1"), 3)).toBe("81.97.145.24");
    expect(clientIp(req({ "x-forwarded-for": "81.97.145.24, 172.71.1.1, 10.1.1.1" }, "x"), 3)).toBe(
      "81.97.145.24",
    );
  });
  it("joins repeated header lines and tolerates spaces", () => {
    expect(clientIp(req({ "x-forwarded-for": ["5.5.5.5,", " 7.7.7.7"] }, "x"), 2)).toBe("5.5.5.5");
  });
  it("falls back to the socket when the header is missing or too short", () => {
    expect(clientIp(req({}, "9.9.9.9"), 3)).toBe("9.9.9.9");
    expect(clientIp(req({ "x-forwarded-for": "1.1.1.1, 2.2.2.2" }, "9.9.9.9"), 3)).toBe("9.9.9.9");
    expect(clientIp(req({}, undefined), 0)).toBe("unknown");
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
