import { readFileSync } from "node:fs";
import type pg from "pg";

const MIGRATIONS = ["001_init.sql"];

/** Applies migrations with migration-owner credentials, never the runtime role. */
export async function migrate(ownerPool: pg.Pool): Promise<void> {
  for (const name of MIGRATIONS) {
    const sql = readFileSync(new URL(`../migrations/${name}`, import.meta.url), "utf8");
    await ownerPool.query(sql);
  }
}
