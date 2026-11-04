/* global process, console, setTimeout */
import { spawn } from "node:child_process";
import { ensureSnapshotPage } from "./snapshot-page.js";
import { existsSync } from "node:fs";
import { loadEnvFile } from "node:process";

if (existsSync(".env")) loadEnvFile(".env");
const children = new Set();
let stopping = false;
function stop(code = 0) {
  if (stopping) return;
  stopping = true;
  process.exitCode = code;
  for (const child of children) child.kill("SIGTERM");
  const timer = setTimeout(() => {
    for (const child of children) child.kill("SIGKILL");
  }, 7000);
  timer.unref();
}
function run(args, onSuccess) {
  const child = spawn(process.execPath, args, { stdio: "inherit", windowsHide: true });
  children.add(child);
  child.once("error", () => {
    console.error("Unable to start development child");
    stop(1);
  });
  child.once("exit", (code) => {
    children.delete(child);
    if (stopping) return;
    if (code === 0 && onSuccess) onSuccess();
    else stop(code || 1);
  });
}
process.once("SIGINT", () => stop());
process.once("SIGTERM", () => stop());
run(["node_modules/typescript/bin/tsc", "-b", "apps/server"], () => {
  ensureSnapshotPage();
  run(["apps/server/dist/main.js"]);
  // CBOARD_WEB_HOST (default 127.0.0.1) is set to 0.0.0.0 only by `npm run dev:lan`.
  run([
    "node_modules/vite/bin/vite.js",
    "apps/web",
    "--host",
    process.env.CBOARD_WEB_HOST ?? "127.0.0.1",
  ]);
});
