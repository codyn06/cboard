import { isUuidV7, type Uuid } from "@cboard/contracts";
import { reject } from "./errors.js";

/**
 * Closed-object reader: every key must be read or declared optional, and unknown
 * keys are rejected ("closed payload", contracts: operation envelope).
 */
export class Obj {
  private readonly seen = new Set<string>();

  constructor(
    private readonly value: unknown,
    private readonly where: string,
  ) {
    if (typeof value !== "object" || value === null || Array.isArray(value)) {
      throw reject("PAYLOAD_INVALID", `${where} must be an object`);
    }
  }

  private raw(key: string): unknown {
    this.seen.add(key);
    return (this.value as Record<string, unknown>)[key];
  }

  private fail(key: string, expected: string): never {
    throw reject("PAYLOAD_INVALID", `${this.where}.${key} must be ${expected}`);
  }

  has(key: string): boolean {
    this.seen.add(key);
    const v = (this.value as Record<string, unknown>)[key];
    return v !== undefined && v !== null;
  }

  str(key: string): string {
    const v = this.raw(key);
    if (typeof v !== "string" || v === "") this.fail(key, "a non-empty string");
    return v;
  }

  optStr(key: string): string | null {
    const v = this.raw(key);
    if (v === undefined || v === null) return null;
    if (typeof v !== "string") this.fail(key, "a string or null");
    return v;
  }

  int(key: string, min = 0): number {
    const v = this.raw(key);
    if (typeof v !== "number" || !Number.isInteger(v) || v < min) {
      this.fail(key, `an integer >= ${String(min)}`);
    }
    return v;
  }

  optInt(key: string, min = 0): number | null {
    const v = this.raw(key);
    if (v === undefined || v === null) return null;
    if (typeof v !== "number" || !Number.isInteger(v) || v < min) {
      this.fail(key, `an integer >= ${String(min)} or null`);
    }
    return v;
  }

  num(key: string): number {
    const v = this.raw(key);
    if (typeof v !== "number" || !Number.isFinite(v)) this.fail(key, "a finite number");
    return v;
  }

  bool(key: string): boolean {
    const v = this.raw(key);
    if (typeof v !== "boolean") this.fail(key, "a boolean");
    return v;
  }

  uuid(key: string): Uuid {
    const v = this.raw(key);
    if (!isUuidV7(v)) this.fail(key, "a UUIDv7");
    return v;
  }

  optUuid(key: string): Uuid | null {
    const v = this.raw(key);
    if (v === undefined || v === null) return null;
    if (!isUuidV7(v)) this.fail(key, "a UUIDv7 or null");
    return v;
  }

  oneOf<T extends string>(key: string, allowed: readonly T[]): T {
    const v = this.raw(key);
    const hit = allowed.find((a) => a === v);
    if (hit === undefined) this.fail(key, `one of ${allowed.join("|")}`);
    return hit;
  }

  obj(key: string): Obj {
    return new Obj(this.raw(key), `${this.where}.${key}`);
  }

  arr(key: string): unknown[] {
    const v = this.raw(key);
    if (!Array.isArray(v)) this.fail(key, "an array");
    return v;
  }

  any(key: string): unknown {
    return this.raw(key);
  }

  /** Call last: rejects keys that were never read. */
  done(): void {
    for (const key of Object.keys(this.value as Record<string, unknown>)) {
      if (!this.seen.has(key)) {
        throw reject("PAYLOAD_INVALID", `${this.where}.${key} is not a known field`);
      }
    }
  }
}
