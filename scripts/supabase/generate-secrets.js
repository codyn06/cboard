/* global process, console */
// Generates the three database passwords and the session secret for the hosted deployment.
// Plaintext goes only to the gitignored .local/supabase-roles.json (mode 0600). Stdout shows the
// SCRAM verifiers (safe to paste into SQL) and the file path, never a plaintext value.
import { randomBytes } from "node:crypto";
import { existsSync, readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { localPath, writeSecretFile } from "./lib.js";
import { scramVerifier } from "./scram.js";

const password = () => randomBytes(32).toString("base64url");

/** A password and its SCRAM verifier. */
export function roleSecret() {
  const value = password();
  return { password: value, verifier: scramVerifier(value) };
}

export function generateSecrets() {
  return {
    migrator: roleSecret(),
    runtime: roleSecret(),
    readonly: roleSecret(),
    sessionSecret: randomBytes(48).toString("base64url"),
  };
}

if (process.argv[1] && fileURLToPath(import.meta.url) === process.argv[1]) {
  const file = localPath("supabase-roles.json");
  // --add-readonly: add the cboard_readonly secret to an existing file, rotating nothing else.
  if (process.argv.includes("--add-readonly")) {
    if (!existsSync(file)) {
      console.error(`${file} not found; run without --add-readonly first`);
      process.exit(1);
    }
    const secrets = JSON.parse(readFileSync(file, "utf8"));
    if (secrets.readonly?.password) {
      console.error(`${file} already has a cboard_readonly secret; nothing changed`);
      process.exit(1);
    }
    secrets.readonly = roleSecret();
    writeSecretFile(file, `${JSON.stringify(secrets, null, 2)}\n`);
    console.log(`cboard_readonly secret added to ${file}`);
    console.log(`cboard_readonly verifier: ${secrets.readonly.verifier}`);
    process.exit(0);
  }
  if (existsSync(file) && !process.argv.includes("--force")) {
    console.error(
      `${file} already exists; pass --force to replace it (this rotates every secret), or ` +
        "--add-readonly to add only the cboard_readonly secret.",
    );
    process.exit(1);
  }
  const secrets = generateSecrets();
  writeSecretFile(file, `${JSON.stringify(secrets, null, 2)}\n`);
  console.log(`secrets written to ${file} (plaintext stays in that file)`);
  console.log(`cboard_migrator verifier: ${secrets.migrator.verifier}`);
  console.log(`cboard_runtime verifier:  ${secrets.runtime.verifier}`);
  console.log(`cboard_readonly verifier: ${secrets.readonly.verifier}`);
}
