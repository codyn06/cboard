/* global setTimeout, console */
// Cold-start wait shared by the kit hooks (brief, check). The hosted service sleeps when idle and
// can need up to a minute to wake, so a failed first request is retried with backoff instead of
// reported as an outage. Dependency-free; packages/code-context/src/wake.ts mirrors it.

export const WAKE_MESSAGE = "hosted service is waking up (up to a minute)";

/** Only transient failures (network, timeout, 5xx) are worth waiting for; 401/403 are not. */
export function isTransient(error) {
  return error?.transient === true;
}

/**
 * Runs `attempt(timeoutMs)` until it succeeds, fails with a non-transient error, or `budgetMs` is
 * spent. `onWake` runs once, at the first transient failure. Rethrows the last error.
 */
export async function retryWake(
  attempt,
  {
    budgetMs,
    attemptMs = 30_000,
    onWake = (message) => console.error(`cboard: ${message}`),
    sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms)),
    now = Date.now,
  },
) {
  const start = now();
  let delay = 1000;
  let woke = false;
  for (;;) {
    const left = budgetMs - (now() - start);
    try {
      return await attempt(Math.max(1000, Math.min(attemptMs, left)));
    } catch (error) {
      if (!isTransient(error)) throw error;
      if (budgetMs - (now() - start) <= delay) throw error;
      if (!woke) {
        woke = true;
        onWake(WAKE_MESSAGE);
      }
      await sleep(delay);
      delay = Math.min(delay * 2, 10_000);
    }
  }
}
