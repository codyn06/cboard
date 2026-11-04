/* global process */
// Builds the board snapshot page (packages/board-snapshot, T8) when it is missing or older than
// its sources or the installed Excalidraw. `node scripts/snapshot-page.js [--quiet]`.
import { execFileSync } from "node:child_process";
import { existsSync, statSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const pkg = join(root, "packages", "board-snapshot");
const built = join(pkg, "dist", "page", "index.html");
const sources = [
  join(pkg, "page", "index.html"),
  join(pkg, "page", "main.ts"),
  join(pkg, "page", "vite.config.ts"),
  join(root, "node_modules", "@excalidraw", "excalidraw", "package.json"),
];

export function snapshotPageStale() {
  if (!existsSync(built)) return true;
  const at = statSync(built).mtimeMs;
  return sources.some((s) => existsSync(s) && statSync(s).mtimeMs > at);
}

export function ensureSnapshotPage({ quiet = false } = {}) {
  if (!snapshotPageStale()) return false;
  execFileSync(
    process.execPath,
    [
      join(root, "node_modules", "vite", "bin", "vite.js"),
      "build",
      "--config",
      "page/vite.config.ts",
    ],
    { cwd: pkg, stdio: quiet ? "ignore" : "inherit", windowsHide: true },
  );
  return true;
}

if (
  process.argv[1] &&
  fileURLToPath(import.meta.url).toLowerCase() === resolve(process.argv[1]).toLowerCase()
)
  ensureSnapshotPage({ quiet: process.argv.includes("--quiet") });
