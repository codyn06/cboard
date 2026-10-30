import { inkOfflineContract } from "./ink-offline-contract.js";

/**
 * Offline ink recovery against a real API and database. It has its own Playwright project and is
 * registered nowhere else, so each test runs exactly once. Needs the CBOARD_PG_* variables that
 * `npm run test:browser:isolated` provisions; without them the suite fails instead of skipping.
 */
inkOfflineContract("custom-board");
