/* global process, console, fetch, AbortSignal */
import { existsSync } from "node:fs";
import { loadEnvFile } from "node:process";
if (existsSync(".env")) loadEnvFile(".env");
const origin = process.env.CBOARD_API_ORIGIN ?? "http://127.0.0.1:5394";
async function main() {
  const request = (path, options) =>
    fetch(origin + path, { ...options, signal: AbortSignal.timeout(10000) });
  const health = await request("/healthz");
  if (!health.ok || !(await health.json()).ok) throw new Error("Database health check failed");
  const token = process.env.CBOARD_API_DEV_MINT_TOKEN;
  if (!token) throw new Error("CBOARD_API_DEV_MINT_TOKEN is required for session smoke");
  const minted = await request("/v1/dev/session", {
    method: "POST",
    headers: {
      origin: process.env.CBOARD_WEB_ORIGIN ?? "http://127.0.0.1:5393",
      "content-type": "application/json",
      "x-cboard-dev-mint-token": token,
    },
    body: JSON.stringify({ principal_id: "019a4000-0000-7000-8000-000000000001" }),
  });
  if (minted.status !== 201) throw new Error("Session mint failed");
  const cookie = minted.headers.get("set-cookie")?.split(";")[0];
  if (!cookie) throw new Error("Session cookie missing");
  const session = await request("/v1/session", { headers: { cookie } });
  if (!session.ok) throw new Error("Session read failed");
  const workspaces = await request("/v1/workspaces", { headers: { cookie } });
  if (!workspaces.ok) throw new Error("Legacy workspace read failed");
  console.log("API database health, dev session and legacy workspace read passed");
}
void main().catch((error) => {
  console.error(error.message);
  process.exitCode = 1;
});
