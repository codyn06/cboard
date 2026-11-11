export function connectCheck(
  env: Record<string, string | undefined>,
  root: string,
  options?: { fetchImpl?: typeof fetch; timeoutMs?: number },
): Promise<{ code: number; message: string }>;
