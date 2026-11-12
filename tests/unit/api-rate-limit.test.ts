import { describe, expect, it } from "vitest";
import { FailureLockout, RateLimiter } from "../../packages/api/src/rate-limit.js";

describe("rate limiting", () => {
  it("starts a fresh window once a lockout has lapsed", () => {
    let t = 0;
    const lock = new FailureLockout(() => new Date(t), 2, 60_000, 10_000);
    lock.fail("u");
    lock.fail("u");
    expect(lock.locked("u")).toBeGreaterThan(0);
    t = 11_000;
    expect(lock.locked("u")).toBe(0);
    lock.fail("u");
    expect(lock.locked("u")).toBe(0);
  });

  it("keeps memory bounded under a flood of distinct keys", () => {
    const t = 0;
    const limiter = new RateLimiter(() => new Date(t));
    for (let i = 0; i < 25_000; i++) limiter.take(`ip:${String(i)}`, 5, 60_000);
    const size = (limiter as unknown as { windows: Map<string, unknown> }).windows.size;
    expect(size).toBeLessThanOrEqual(10_001);
  });
});
