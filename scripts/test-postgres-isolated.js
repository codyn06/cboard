import { spawn } from "node:child_process";
import process from "node:process";
import { fileURLToPath, URL } from "node:url";
import { withDisposablePostgres } from "./disposable-postgres.js";

const root = fileURLToPath(new URL("../", import.meta.url));
const npmCli = process.env.npm_execpath;
if (!npmCli) throw new Error("invoke this runner with npm run test:isolated");

process.exitCode = await withDisposablePostgres(
  "isolated",
  (urls) =>
    new Promise((resolve, reject) => {
      const child = spawn(process.execPath, [npmCli, "test", ...process.argv.slice(2)], {
        cwd: root,
        windowsHide: true,
        stdio: "inherit",
        env: { ...process.env, ...urls },
      });
      child.once("error", reject);
      child.once("exit", (status, signal) =>
        signal ? reject(new Error(`tests ended by ${signal}`)) : resolve(status ?? 1),
      );
    }),
);
