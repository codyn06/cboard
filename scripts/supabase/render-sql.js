/* global console, URL */
// Fills the verifier placeholders of 01-roles-and-database.sql from .local/supabase-roles.json and
// writes .local/supabase-01-roles-and-database.sql (gitignored). Prints the path only.
import { readFileSync, writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { renderRolesSql, rolesSqlTemplate } from "./lib.js";
import { secretsPath } from "./generate-secrets.js";

const out = fileURLToPath(
  new URL("../../.local/supabase-01-roles-and-database.sql", import.meta.url),
);
const secrets = JSON.parse(readFileSync(secretsPath, "utf8"));
writeFileSync(
  out,
  renderRolesSql(rolesSqlTemplate(), {
    migratorVerifier: secrets.migrator.verifier,
    runtimeVerifier: secrets.runtime.verifier,
  }),
);
console.log(`rendered ${out}`);
