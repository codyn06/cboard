import { canonicalJson } from "@cboard/contracts";
import { createHash } from "node:crypto";

export { canonicalJson };

export function sha256(text: string): string {
  return createHash("sha256").update(text, "utf8").digest("hex");
}

export function digestOf(value: unknown): string {
  return sha256(canonicalJson(value));
}
