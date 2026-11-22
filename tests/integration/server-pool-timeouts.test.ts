import { afterAll, describe, expect, it } from "vitest";
import { createPool, parseConfig } from "../../apps/server/dist/index.js";
import { setupUrls } from "./harness.js";

// #42: session timeouts are set before a connection is handed out, with no deprecated
// "client.query() while already executing a query" warning (removed in pg@9).
describe("API pool session timeouts", () => {
  const { runtime } = setupUrls();
  const pool = createPool(
    parseConfig({
      CBOARD_PG_RUNTIME_URL: runtime,
      CBOARD_API_SESSION_SECRET: "s".repeat(48),
    }),
  );
  afterAll(() => pool.end());

  it("applies the timeouts to every pooled connection without a pg deprecation warning", async () => {
    const warnings: Error[] = [];
    const onWarning = (w: Error) => warnings.push(w);
    process.on("warning", onWarning);
    try {
      const [a, b] = await Promise.all([pool.connect(), pool.connect()]);
      for (const client of [a, b]) {
        const { rows } = await client.query(
          "SELECT current_setting('statement_timeout') AS s, current_setting('idle_in_transaction_session_timeout') AS i",
        );
        expect(rows[0]).toEqual({ s: "4500ms", i: "30s" });
        client.release();
      }
      const first = await pool.query<{ statement_timeout: string }>("SHOW statement_timeout");
      expect(first.rows[0]?.statement_timeout).toBe("4500ms");
      await new Promise((r) => setTimeout(r, 50));
    } finally {
      process.off("warning", onWarning);
    }
    expect(warnings.map((w) => w.message)).toEqual([]);
  });

  it("cancels a long statement server-side before the client-side query_timeout", async () => {
    await expect(pool.query("SELECT pg_sleep(6)")).rejects.toThrow(/statement timeout/);
  }, 10000);
});
