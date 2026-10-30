import { spawn } from "node:child_process";
import { createRequire } from "node:module";
import path from "node:path";
import process from "node:process";
import { fileURLToPath, URL } from "node:url";
import { withDisposablePostgres } from "./disposable-postgres.js";

/**
 * `npm run test:browser:isolated -- [playwright args]`: builds, provisions a fresh disposable
 * PostgreSQL instance (roles included), runs Playwright with the three CBOARD_PG_*_URL
 * variables set so the real-server ink specs can never skip, then tears down only that
 * instance. It fails clearly when PostgreSQL tooling is missing.
 */
const root = fileURLToPath(new URL("../", import.meta.url));
const require = createRequire(import.meta.url);
const tsc = require.resolve("typescript/bin/tsc");
const playwright = path.join(
  path.dirname(require.resolve("@playwright/test/package.json")),
  "cli.js",
);

function run(script, args, env) {
  return new Promise((resolve, reject) => {
    const child = spawn(process.execPath, [script, ...args], {
      cwd: root,
      windowsHide: true,
      stdio: "inherit",
      env: { ...process.env, ...env },
    });
    child.once("error", reject);
    child.once("exit", (status, signal) =>
      signal
        ? reject(new Error(`${path.basename(script)} ended by ${signal}`))
        : resolve(status ?? 1),
    );
  });
}

process.exitCode = await withDisposablePostgres("browser", async (urls) => {
  const built = await run(tsc, ["-b"], {});
  if (built !== 0) return built;
  return run(
    playwright,
    ["test", "-c", "tests/browser/playwright.config.ts", ...process.argv.slice(2)],
    urls,
  );
});
