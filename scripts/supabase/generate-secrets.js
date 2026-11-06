/* global process, console, URL */
// Generates the two database passwords and the session secret for the hosted deployment.
// Plaintext goes only to the gitignored .local/supabase-roles.json (mode 0600). Stdout shows the
// SCRAM verifiers (safe to paste into SQL) and the file path, never a plaintext value.
import { randomBytes } from "node:crypto";
import { existsSync, mkdirSync, writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { scramVerifier } from "./scram.js";

export const secretsPath = fileURLToPath(
  new URL("../../.local/supabase-roles.json", import.meta.url),
);

export function generateSecrets() {
  const password = () => randomBytes(32).toString("base64url");
  const migrator = password();
  const runtime = password();
  return {
    migrator: { password: migrator, verifier: scramVerifier(migrator) },
    runtime: { password: runtime, verifier: scramVerifier(runtime) },
    sessionSecret: randomBytes(48).toString("base64url"),
  };
}

if (process.argv[1] && fileURLToPath(import.meta.url) === process.argv[1]) {
  if (existsSync(secretsPath) && !process.argv.includes("--force")) {
    console.error(
      `${secretsPath} already exists; pass --force to replace it (this rotates every secret).`,
    );
    process.exit(1);
  }
  const secrets = generateSecrets();
  mkdirSync(fileURLToPath(new URL("../../.local/", import.meta.url)), { recursive: true });
  writeFileSync(secretsPath, `${JSON.stringify(secrets, null, 2)}\n`, { mode: 0o600 });
  console.log(`secrets written to ${secretsPath} (plaintext stays in that file)`);
  console.log(`cboard_migrator verifier: ${secrets.migrator.verifier}`);
  console.log(`cboard_runtime verifier:  ${secrets.runtime.verifier}`);
}
