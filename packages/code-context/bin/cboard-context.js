#!/usr/bin/env node
/* global process, console */
// Tracked wrapper exists during npm ci, before TypeScript emits dist/cli.js.
import { sync } from "../dist/cli.js";
if (process.argv[2] !== "sync") {
  console.error(
    "Usage: cboard-context sync --repo PATH [--project UUID --server URL --token-env CBOARD_PAT]",
  );
  process.exitCode = 1;
} else {
  await sync(process.argv.slice(3)).catch((error) => {
    console.error(error instanceof Error ? error.message : "Context sync failed");
    process.exitCode = 1;
  });
}
