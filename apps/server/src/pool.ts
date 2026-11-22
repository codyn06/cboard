import pg from "pg";
import { poolConfigFor, type ServerConfig } from "./config.js";

/** Cancel a runaway statement server-side, a little before query_timeout abandons it client-side. */
export const STATEMENT_TIMEOUT_MS = 4500;
export const IDLE_IN_TRANSACTION_TIMEOUT_MS = 30000;

/**
 * A client that sets the session timeouts before the pool hands it out. query_timeout only
 * abandons a statement client-side; Postgres keeps running it, holding its locks, so cancel
 * server-side first (statement_timeout < query_timeout) and end sessions left idle mid-transaction.
 * A SET after connect rather than startup parameters, which hosted poolers may reject, and
 * awaited so the first real query never queues behind it (deprecated in pg@9).
 */
class TimeoutClient extends pg.Client {
  // The pool calls connect(callback); direct callers get a promise. Mirrors both pg forms.
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  override connect(...args: any[]): any {
    const callback = args[0] as ((error?: Error) => void) | undefined;
    const ready = super.connect().then(async () => {
      await this.query(
        `SET statement_timeout = ${String(STATEMENT_TIMEOUT_MS)}; SET idle_in_transaction_session_timeout = ${String(IDLE_IN_TRANSACTION_TIMEOUT_MS)}`,
      );
      return this;
    });
    if (!callback) return ready;
    ready.then(
      () => {
        callback();
      },
      (error: unknown) => {
        // Drop the half-configured connection before the pool discards it.
        this.end().catch(() => undefined);
        callback(error as Error);
      },
    );
  }
}

export function createPool(config: ServerConfig): pg.Pool {
  return new pg.Pool({
    ...poolConfigFor(config),
    Client: TimeoutClient,
    connectionTimeoutMillis: 5000,
    query_timeout: 5000,
  });
}
