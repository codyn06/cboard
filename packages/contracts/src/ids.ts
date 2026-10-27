import { v7, validate, version } from "uuid";

/** UUIDv7 string; every record and operation ID (contracts: common record rules). */
export type Uuid = string & { readonly __brand: "Uuid" };

export function newId(): Uuid {
  return v7() as Uuid;
}

export function isUuidV7(value: unknown): value is Uuid {
  return typeof value === "string" && validate(value) && version(value) === 7;
}
