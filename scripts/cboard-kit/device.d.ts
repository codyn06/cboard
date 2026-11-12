import type { KeyObject } from "node:crypto";

export class DeviceError extends Error {
  transient: boolean;
}
export function decryptToken(privateKey: KeyObject, encrypted: string): string;
export function openBrowser(url: string): void;
export function deviceLogin(options: {
  server: string;
  fetchImpl?: typeof fetch;
  print?: (line: string) => void;
  /** null skips opening a browser. */
  open?: ((url: string) => void) | null;
  sleep?: (ms: number) => Promise<void>;
  now?: () => number;
  wakeBudgetMs?: number;
}): Promise<{ token: string; projectId: string; scopes: string[]; expiresAt: string }>;
