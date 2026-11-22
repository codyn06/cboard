import pg from "pg";
import { poolConfigFor, type ServerConfig } from "./config.js";

/** Cancel a runaway statement server-side, a little before query_timeout abandons it client-side. */
export const STATEMENT_TIMEOUT_MS = 4500;
export const IDLE_IN_TRANSACTION_TIMEOUT_MS = 30000;

/**
 * query_timeout only abandons a statement client-side; Postgres keeps running it, holding its
 * locks, so cancel server-side first (statement_timeout < query_timeout) and end sessions left
 * idle mid-transaction. A SET rather than startup parameters, which hosted poolers may reject;
 * session-level, so it needs Supavisor session mode (transaction mode would drop it).
 * pg-pool's onConnect awaits it before handing the client out, so the first real query never
 * queues behind it (deprecated in pg@9), and ends the client if it fails.
 */
export function createPool(config: ServerConfig): pg.Pool {
  return new pg.Pool({
    ...poolConfigFor(config),
    connectionTimeoutMillis: 5000,
    query_timeout: 5000,
    // @types/pg types onConnect as returning void; pg-pool 3.14 awaits the promise (index.js:288).
    // eslint-disable-next-line @typescript-eslint/no-misused-promises
    onConnect: async (client) => {
      await client.query(
        `SET statement_timeout = ${String(STATEMENT_TIMEOUT_MS)}; SET idle_in_transaction_session_timeout = ${String(IDLE_IN_TRANSACTION_TIMEOUT_MS)}`,
      );
    },
  });
}
