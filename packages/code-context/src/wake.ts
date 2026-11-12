// Cold-start wait for the code-sync client. Mirrors scripts/cboard-kit/wait.js (the kit is plain
// JS that ships separately and cannot be imported here); keep the two in step.

export const WAKE_MESSAGE = "hosted service is waking up (up to a minute)";
export const WAKE_BUDGET_MS = 90_000;

export interface WakeOptions {
  budgetMs?: number;
  attemptMs?: number;
  onWake?: (message: string) => void;
  sleep?: (ms: number) => Promise<void>;
  now?: () => number;
}

/** A failure that may be the service waking: a network error, a timeout or a 5xx. */
export function isTransient(error: unknown): boolean {
  const status = (error as { status?: unknown } | null)?.status;
  if (typeof status === "number") return status >= 500;
  return error instanceof TypeError || (error as { name?: string } | null)?.name === "TimeoutError";
}

/** Runs `attempt` until it succeeds, fails for good, or the budget is spent (backoff 1 s to 10 s). */
export async function retryWake<T>(
  attempt: (timeoutMs: number) => Promise<T>,
  {
    budgetMs = WAKE_BUDGET_MS,
    attemptMs = 30_000,
    onWake = (m) => void process.stderr.write(`cboard: ${m}\n`),
    sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms)),
    now = Date.now,
  }: WakeOptions = {},
): Promise<T> {
  const start = now();
  let delay = 1000;
  let woke = false;
  for (;;) {
    const left = budgetMs - (now() - start);
    try {
      return await attempt(Math.max(1000, Math.min(attemptMs, left)));
    } catch (error) {
      if (!isTransient(error) || budgetMs - (now() - start) <= delay) throw error;
      if (!woke) {
        woke = true;
        onWake(WAKE_MESSAGE);
      }
      await sleep(delay);
      delay = Math.min(delay * 2, 10_000);
    }
  }
}
