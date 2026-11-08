import type pg from "pg";

/**
 * Drops a scratch database after its pools have ended. `Pool.end()` resolves once each client has
 * sent its Terminate message, not once the backend has exited, so a `DROP DATABASE ... WITH (FORCE)`
 * issued straight away can SIGTERM a backend that is still closing; the client then receives the
 * server's FATAL 57P01 ("terminating connection due to administrator command") after pg has
 * removed its error listener, and node reports it as uncaught. In Playwright that fails whichever
 * test the teardown belongs to. Waiting for the database's backends to disappear first avoids
 * forcing any live connection; FORCE remains for backends that never leave.
 */
export async function dropDatabaseAfterClose(
  admin: Pick<pg.Pool, "query">,
  name: string,
  { timeoutMs = 10_000 }: { timeoutMs?: number } = {},
): Promise<void> {
  if (!/^[a-z_][a-z0-9_]*$/.test(name)) throw new Error(`unsafe database name: ${name}`);
  const deadline = Date.now() + timeoutMs;
  for (;;) {
    const { rowCount } = await admin.query("SELECT 1 FROM pg_stat_activity WHERE datname = $1", [
      name,
    ]);
    if (rowCount === 0 || Date.now() >= deadline) break;
    await new Promise((resolve) => setTimeout(resolve, 10));
  }
  await admin.query(`DROP DATABASE IF EXISTS ${name} WITH (FORCE)`);
}
