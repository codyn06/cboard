// Teardown of scratch databases (the browser-suite flake): wait for backends to leave before the
// FORCE drop, and still drop when one never leaves.
import { randomBytes } from "node:crypto";
import { dropDatabaseAfterClose } from "@cboard/postgres";
import pg from "pg";
import { afterAll, beforeAll, describe, expect, it } from "vitest";

let admin: pg.Pool;
const url = (name: string) => {
  const u = new URL(process.env.CBOARD_PG_ADMIN_URL ?? "");
  u.pathname = `/${name}`;
  return u.toString();
};
const exists = async (name: string) =>
  (await admin.query("SELECT 1 FROM pg_database WHERE datname = $1", [name])).rowCount === 1;

beforeAll(() => {
  admin = new pg.Pool({ connectionString: process.env.CBOARD_PG_ADMIN_URL, max: 2 });
});
afterAll(async () => {
  await admin.end();
});

describe("dropDatabaseAfterClose", () => {
  it("refuses a name that is not a plain identifier", async () => {
    await expect(dropDatabaseAfterClose(admin, "x; DROP DATABASE postgres")).rejects.toThrow(
      "unsafe database name",
    );
  });

  it("waits for a closing connection to leave, then drops", async () => {
    const name = `cboard_drop_${randomBytes(4).toString("hex")}`;
    await admin.query(`CREATE DATABASE ${name}`);
    const client = new pg.Client({ connectionString: url(name) });
    await client.connect();
    const errors: unknown[] = [];
    client.on("error", (e) => errors.push(e));
    setTimeout(() => void client.end(), 150);
    const started = Date.now();
    await dropDatabaseAfterClose(admin, name);
    expect(Date.now() - started).toBeGreaterThanOrEqual(100);
    expect(await exists(name)).toBe(false);
    expect(errors).toEqual([]); // the connection was never forced
  });

  it("still drops when a backend never leaves", async () => {
    const name = `cboard_drop_${randomBytes(4).toString("hex")}`;
    await admin.query(`CREATE DATABASE ${name}`);
    const client = new pg.Client({ connectionString: url(name) });
    await client.connect();
    const errors: Error[] = [];
    client.on("error", (e) => errors.push(e));
    await dropDatabaseAfterClose(admin, name, { timeoutMs: 100 });
    expect(await exists(name)).toBe(false);
    await expect
      .poll(() => errors.map((e) => e.message))
      .toContain("terminating connection due to administrator command");
  });
});
