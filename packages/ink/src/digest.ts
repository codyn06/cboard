import { canonicalJson, type InkPoint } from "@cboard/contracts";

/** Browser twin of the service's chunkDigest: SHA-256 hex of canonical JSON of raw points. */
export async function chunkDigest(points: readonly InkPoint[]): Promise<string> {
  const bytes = new TextEncoder().encode(canonicalJson(points));
  const hash = await globalThis.crypto.subtle.digest("SHA-256", bytes);
  return Array.from(new Uint8Array(hash), (b) => b.toString(16).padStart(2, "0")).join("");
}
