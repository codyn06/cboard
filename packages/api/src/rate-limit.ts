import { HttpError } from "./http.js";

// shortcut: in-process counters, so limits are per API instance and reset on restart; move to a
// shared store when the API runs on more than one instance.
const SWEEP_AT = 10_000;

/** Fixed-window counter per key. */
export class RateLimiter {
  private readonly windows = new Map<string, { count: number; resetAt: number }>();
  constructor(private readonly now: () => Date) {}

  /** Counts one hit. Returns 0 when allowed, else the seconds to wait. */
  take(key: string, max: number, windowMs: number): number {
    const t = this.now().getTime();
    if (this.windows.size > SWEEP_AT) {
      for (const [k, w] of this.windows) if (w.resetAt <= t) this.windows.delete(k);
    }
    let w = this.windows.get(key);
    if (!w || w.resetAt <= t) {
      w = { count: 0, resetAt: t + windowMs };
      this.windows.set(key, w);
    }
    w.count += 1;
    return w.count > max ? Math.max(1, Math.ceil((w.resetAt - t) / 1000)) : 0;
  }
}

/** Locks a key out for `lockMs` once it fails `max` times within `windowMs`. */
export class FailureLockout {
  private readonly state = new Map<
    string,
    { fails: number; windowEnd: number; lockedUntil: number }
  >();
  constructor(
    private readonly now: () => Date,
    private readonly max: number,
    private readonly windowMs: number,
    private readonly lockMs: number,
  ) {}

  /** Seconds left on the lockout, or 0. */
  locked(key: string): number {
    const left = (this.state.get(key)?.lockedUntil ?? 0) - this.now().getTime();
    return left > 0 ? Math.ceil(left / 1000) : 0;
  }

  fail(key: string): void {
    const t = this.now().getTime();
    let s = this.state.get(key);
    if (!s || (s.windowEnd <= t && s.lockedUntil <= t)) {
      s = { fails: 0, windowEnd: t + this.windowMs, lockedUntil: 0 };
      this.state.set(key, s);
    }
    s.fails += 1;
    if (s.fails >= this.max) s.lockedUntil = t + this.lockMs;
  }
}

export function tooMany(retryAfterSeconds: number): HttpError {
  return new HttpError(
    429,
    "RATE_LIMITED",
    `too many requests, retry in ${String(retryAfterSeconds)}s`,
  );
}
