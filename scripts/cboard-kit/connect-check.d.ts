export function connectCheck(
  env: Record<string, string | undefined>,
  root: string,
  options?: {
    fetchImpl?: typeof fetch;
    timeoutMs?: number;
    wake?: Partial<Parameters<typeof import("./wait.js").retryWake>[1]>;
  },
): Promise<{ code: number; message: string }>;
