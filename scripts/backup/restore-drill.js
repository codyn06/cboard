/* global process, console */
// Restore drill (#31), run on the owner's machine, where the age private key is:
//   npm run backup:restore-drill -- <cboard.dump.age> <manifest.json> --identity <age key file>
// Checks the file against the manifest's sha256, decrypts it into a temporary directory, restores
// it into a brand-new disposable PostgreSQL (scripts/disposable-postgres.js; needs CBOARD_PG_BIN
// or the standard Windows install), and compares row counts and migrations with the manifest.
// Exit 0 = PASS. The decrypted dump and the instance are always removed.
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { parseArgs } from "node:util";
import { withDisposablePostgres } from "../disposable-postgres.js";
import { runCli } from "../supabase/run-migration.js";
import { compareManifest, restoreAndCollect, verifyRelink } from "./lib.js";

// Roles a Supabase-hosted dump may name in grants; created NOLOGIN in the disposable instance.
// cboard_readonly (sql/01a) holds SELECT grants on the hosted cboard tables.
const SUPABASE_ROLES = [
  "postgres",
  "supabase_admin",
  "anon",
  "authenticated",
  "service_role",
  "cboard_readonly",
];

await runCli("backup:restore-drill", async () => {
  const { values, positionals } = parseArgs({
    allowPositionals: true,
    options: { identity: { type: "string" } },
  });
  const [encrypted, manifestPath] = positionals;
  if (!encrypted || !manifestPath || !values.identity) {
    throw new Error(
      "usage: npm run backup:restore-drill -- <cboard.dump.age> <manifest.json> --identity <key>",
    );
  }
  const manifest = JSON.parse(readFileSync(manifestPath, "utf8"));
  const sha256 = createHash("sha256").update(readFileSync(encrypted)).digest("hex");
  if (sha256 !== manifest.sha256) {
    throw new Error(`sha256 mismatch: manifest ${manifest.sha256}, file ${sha256}`);
  }

  const work = mkdtempSync(path.join(tmpdir(), "cboard-drill-"));
  try {
    const plain = path.join(work, "cboard.dump");
    execFileSync(
      process.env["AGE_BIN"] || "age",
      ["-d", "-i", values.identity, "-o", plain, encrypted],
      { stdio: ["ignore", "inherit", "inherit"], windowsHide: true },
    );
    let relink = { status: "skipped", cleared: 0 };
    const restored = await withDisposablePostgres("restore-drill", (urls) =>
      restoreAndCollect({
        adminUrl: urls.CBOARD_PG_ADMIN_URL,
        database: "cboard",
        file: plain,
        standInRoles: SUPABASE_ROLES,
        // #51: the relink a real restore needs, proven on the restored copy.
        afterRestore: async (client) => {
          relink = await verifyRelink(client);
        },
      }),
    );
    const problems = compareManifest(manifest, restored);
    const rows = Object.values(restored.tables).reduce((sum, n) => sum + n, 0);
    console.log(
      [
        `Restore drill ${new Date().toISOString()}`,
        `backup: ${manifest.createdAt} (commit ${manifest.commit}, ${manifest.pgDump})`,
        `restored: ${Object.keys(restored.tables).length} tables, ${rows} rows, ` +
          `latest migration ${restored.latestMigration}`,
        problems.length === 0 ? "PASS" : `FAIL\n${problems.map((p) => `  - ${p}`).join("\n")}`,
        relink.status === "pass"
          ? `relink: PASS (${relink.cleared} identities cleared; sign-in re-linked an existing user)`
          : relink.status === "skipped"
            ? "relink: skipped (no users with a Supabase identity)"
            : `relink: FAIL (${relink.cleared} identities cleared; sign-in did not return the existing user)`,
      ].join("\n"),
    );
    if (problems.length > 0 || relink.status === "fail") process.exitCode = 1;
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
});
