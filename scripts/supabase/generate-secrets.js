/* global process, console */
// Generates the two database passwords and the session secret for the hosted deployment.
// Plaintext goes only to the gitignored .local/supabase-roles.json (mode 0600). Stdout shows the
// SCRAM verifiers (safe to paste into SQL) and the file path, never a plaintext value.
import { randomBytes } from "node:crypto";
import { existsSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { localPath, writeSecretFile } from "./lib.js";
import { scramVerifier } from "./scram.js";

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
  const file = localPath("supabase-roles.json");
  if (existsSync(file) && !process.argv.includes("--force")) {
    console.error(
      `${file} already exists; pass --force to replace it (this rotates every secret).`,
    );
    process.exit(1);
  }
  const secrets = generateSecrets();
  writeSecretFile(file, `${JSON.stringify(secrets, null, 2)}\n`);
  console.log(`secrets written to ${file} (plaintext stays in that file)`);
  console.log(`cboard_migrator verifier: ${secrets.migrator.verifier}`);
  console.log(`cboard_runtime verifier:  ${secrets.runtime.verifier}`);
}
