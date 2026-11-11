/* global process, console */
// SessionStart hook for the cboard repository: the portable brief (scripts/cboard-kit/brief.js)
// run against this repository's .cboard.json, after loading .env for the local dev graph.
//   node scripts/graph-brief.js
import { existsSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { loadEnvFile } from "node:process";
import { fileURLToPath } from "node:url";
import { briefForRoot, hookOutput } from "./cboard-kit/brief.js";

export * from "./cboard-kit/brief.js";

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
  if (existsSync(join(root, ".env"))) loadEnvFile(join(root, ".env"));
  const brief = await briefForRoot({
    root,
    kitDir: join(root, "scripts", "cboard-kit"),
    fixHint: "run `npm run graph:up`",
  });
  console.log(hookOutput(brief));
}
