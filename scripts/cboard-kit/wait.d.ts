export const WAKE_MESSAGE: string;
export function isTransient(error: unknown): boolean;
export function retryWake<T>(
  attempt: (timeoutMs: number) => Promise<T>,
  options: {
    budgetMs: number;
    attemptMs?: number;
    onWake?: (message: string) => void;
    sleep?: (ms: number) => Promise<void>;
    now?: () => number;
  },
): Promise<T>;
