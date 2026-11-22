import { afterAll, describe, expect, it } from "vitest";
import { createPool, parseConfig } from "../../apps/server/dist/index.js";
import { setupUrls } from "./harness.js";

// #42: session timeouts are set before a connection is handed out, so no query queues behind
// them ("client.query() while already executing a query" is deprecated and removed in pg@9).
describe("API pool session timeouts", () => {
  const { runtime } = setupUrls();
  const pool = createPool(
    parseConfig({
      CBOARD_PG_RUNTIME_URL: runtime,
      CBOARD_API_SESSION_SECRET: "s".repeat(48),
    }),
  );
  afterAll(() => pool.end());

  it("applies the timeouts to every pooled connection before handing it out", async () => {
    const [a, b] = await Promise.all([pool.connect(), pool.connect()]);
    for (const client of [a, b]) {
      // The old on-connect SET was still running here, so the next query queued behind it.
      const internals = client as unknown as { activeQuery: unknown; queryQueue: unknown[] };
      expect(internals.activeQuery ?? null).toBeNull();
      expect(internals.queryQueue).toEqual([]);
      const { rows } = await client.query(
        "SELECT current_setting('statement_timeout') AS s, current_setting('idle_in_transaction_session_timeout') AS i",
      );
      expect(rows[0]).toEqual({ s: "4500ms", i: "30s" });
      client.release();
    }
    const first = await pool.query<{ statement_timeout: string }>("SHOW statement_timeout");
    expect(first.rows[0]?.statement_timeout).toBe("4500ms");
  });

  it("cancels a long statement server-side before the client-side query_timeout", async () => {
    await expect(pool.query("SELECT pg_sleep(6)")).rejects.toThrow(/statement timeout/);
  }, 10000);
});
