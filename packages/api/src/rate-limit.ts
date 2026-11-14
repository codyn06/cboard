import { HttpError } from "./http.js";

// shortcut: in-process counters, so limits are per API instance and reset on restart; move to a
// shared store when the API runs on more than one instance.
const SWEEP_AT = 10_000;

/** Drops expired entries, then the oldest ones, so a flood of keys cannot grow the map without bound. */
function trim<V>(map: Map<string, V>, expired: (v: V) => boolean): void {
  if (map.size <= SWEEP_AT) return;
  for (const [k, v] of map) if (expired(v)) map.delete(k);
  for (const k of map.keys()) {
    if (map.size <= SWEEP_AT) break;
    map.delete(k);
  }
}

/** Fixed-window counter per key. */
export class RateLimiter {
  private readonly windows = new Map<string, { count: number; resetAt: number }>();
  constructor(private readonly now: () => Date) {}

  /** Counts one hit. Returns 0 when allowed, else the seconds to wait. */
  take(key: string, max: number, windowMs: number): number {
    const t = this.now().getTime();
    trim(this.windows, (w) => w.resetAt <= t);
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
    trim(this.state, (v) => v.windowEnd <= t && v.lockedUntil <= t);
    let s = this.state.get(key);
    // A lapsed lockout starts a fresh window: one more failure must not relock at once.
    if (!s || (s.lockedUntil <= t && (s.lockedUntil > 0 || s.windowEnd <= t))) {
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
    retryAfterSeconds,
  );
}
