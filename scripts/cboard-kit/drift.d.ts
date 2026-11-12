export const REGISTRY_URL: string;
export const CACHE_FILE: string;
export function isOlder(a: string, b: string): boolean;
export function latestVersion(options: {
  dir: string;
  fetchImpl?: typeof fetch;
  now?: number;
}): Promise<string | undefined>;
export function driftLine(kit: string | undefined, latest: string | undefined): string;
