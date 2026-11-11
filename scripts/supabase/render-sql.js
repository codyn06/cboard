/* global console, process */
// Fills the verifier placeholders of 01-roles-and-database.sql from .local/supabase-roles.json and
// writes, all gitignored: supabase-01a-roles.sql, supabase-01b-create-database.sql,
// supabase-01c-database-grants.sql (one MCP/SQL-editor call each) and the combined
// supabase-01-roles-and-database.sql. Prints the paths only.
import {
  loadSecrets,
  localPath,
  renderRolesSql,
  rolesSqlTemplate,
  splitParts,
  writeSecretFile,
} from "./lib.js";

try {
  const secrets = loadSecrets();
  if (!secrets.readonly?.verifier) {
    throw new Error('no cboard_readonly secret; run "npm run supabase:secrets -- --add-readonly"');
  }
  const sql = renderRolesSql(rolesSqlTemplate(), {
    migratorVerifier: secrets.migrator.verifier,
    runtimeVerifier: secrets.runtime.verifier,
    readonlyVerifier: secrets.readonly.verifier,
  });
  const files = { "supabase-01-roles-and-database.sql": sql };
  for (const [name, body] of Object.entries(splitParts(sql))) files[`supabase-${name}.sql`] = body;
  for (const [name, body] of Object.entries(files)) {
    writeSecretFile(localPath(name), body);
    console.log(`rendered ${localPath(name)}`);
  }
} catch (error) {
  console.error(`render failed: ${error.message}`);
  process.exitCode = 1;
}
