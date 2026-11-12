import type { CboardConfig, CboardReference } from "./config.js";
export function checkReference(
  config: CboardConfig,
  reference: CboardReference,
  options?: { fetchImpl?: typeof fetch; timeoutMs?: number },
): Promise<{ name: string; ok: boolean; title?: string; readOnly?: boolean; message: string }>;
