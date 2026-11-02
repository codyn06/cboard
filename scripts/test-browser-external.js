import { spawn } from "node:child_process";
import { createRequire } from "node:module";
import path from "node:path";
import process from "node:process";
import { fileURLToPath, URL } from "node:url";

/**
 * `npm run test:browser:external -- [playwright args]`: builds and runs Playwright against an
 * externally provisioned PostgreSQL. CBOARD_PG_ADMIN_URL, CBOARD_PG_OWNER_URL and
 * CBOARD_PG_RUNTIME_URL are all required; it fails clearly when any is missing and never skips.
 * Use `npm run test:browser` for the disposable instance this repo provisions itself.
 */
const required = ["CBOARD_PG_ADMIN_URL", "CBOARD_PG_OWNER_URL", "CBOARD_PG_RUNTIME_URL"];
const missing = required.filter((name) => !process.env[name]);
if (missing.length > 0) {
  process.stderr.write(
    `test:browser:external requires ${missing.join(", ")}. Provide all of ${required.join(", ")}, ` +
      "or run `npm run test:browser` to use a disposable PostgreSQL instance.\n",
  );
  process.exit(1);
}

const root = fileURLToPath(new URL("../", import.meta.url));
const require = createRequire(import.meta.url);
const tsc = require.resolve("typescript/bin/tsc");
const playwright = path.join(
  path.dirname(require.resolve("@playwright/test/package.json")),
  "cli.js",
);

function run(script, args) {
  return new Promise((resolve, reject) => {
    const child = spawn(process.execPath, [script, ...args], {
      cwd: root,
      windowsHide: true,
      stdio: "inherit",
    });
    child.once("error", reject);
    child.once("exit", (status, signal) =>
      signal
        ? reject(new Error(`${path.basename(script)} ended by ${signal}`))
        : resolve(status ?? 1),
    );
  });
}

const built = await run(tsc, ["-b"]);
process.exitCode =
  built !== 0
    ? built
    : await run(playwright, [
        "test",
        "-c",
        "tests/browser/playwright.config.ts",
        ...process.argv.slice(2),
      ]);
