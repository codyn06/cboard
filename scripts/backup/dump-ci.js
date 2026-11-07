/* global process, console */
// CI nightly backup (#31): pg_dump of the cboard database as cboard_migrator through the
// Supabase session pooler, encrypted with age to BACKUP_AGE_RECIPIENT (a public key; the private
// key never enters GitHub), plus a data-free manifest.json. Writes only to BACKUP_OUT_DIR
// (cboard.dump.age, manifest.json); the plaintext dump lives in a temporary directory that is
// always removed. Runbook: docs/runbooks/backup.md.
//   needs: SUPABASE_PROJECT_REF, SUPABASE_POOLER_HOST, SUPABASE_CA_CERT (path to the root CA),
//          SUPABASE_MIGRATOR_PASSWORD, BACKUP_AGE_RECIPIENT [, SUPABASE_POOLER_PORT,
//          BACKUP_OUT_DIR (default backup-out), AGE_BIN]
//   --dry-run  validates the inputs; does not connect.
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import {
  appendFileSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { runCli } from "../supabase/run-migration.js";
import { buildCiMigratorUrl, maskUrl } from "../supabase/lib.js";
import { dumpWithManifest, parseAgeRecipient, pgDumpVersion } from "./lib.js";

await runCli("backup:dump:ci", async () => {
  const url = buildCiMigratorUrl(process.env);
  const recipient = parseAgeRecipient(process.env["BACKUP_AGE_RECIPIENT"]);
  console.log(`migrator URL: ${maskUrl(url)}`);
  if (process.argv.includes("--dry-run")) {
    console.log("dry run: inputs are valid; nothing connected");
    return;
  }

  const outDir = path.resolve(process.env["BACKUP_OUT_DIR"] || "backup-out");
  mkdirSync(outDir, { recursive: true });
  const encrypted = path.join(outDir, "cboard.dump.age");
  const work = mkdtempSync(path.join(process.env["RUNNER_TEMP"] || tmpdir(), "cboard-backup-"));
  let manifest;
  try {
    const plain = path.join(work, "cboard.dump");
    manifest = await dumpWithManifest({ url, file: plain });
    execFileSync(process.env["AGE_BIN"] || "age", ["-r", recipient, "-o", encrypted, plain], {
      stdio: ["ignore", "inherit", "inherit"],
    });
  } finally {
    rmSync(work, { recursive: true, force: true });
  }

  const full = {
    format: 1,
    createdAt: new Date().toISOString(),
    commit: process.env["GITHUB_SHA"] ?? null,
    database: "cboard",
    pgDump: await pgDumpVersion(),
    ...manifest,
    file: "cboard.dump.age",
    bytes: statSync(encrypted).size,
    sha256: createHash("sha256").update(readFileSync(encrypted)).digest("hex"),
  };
  writeFileSync(path.join(outDir, "manifest.json"), `${JSON.stringify(full, null, 2)}\n`);

  const rows = Object.values(full.tables).reduce((sum, n) => sum + n, 0);
  const summary = [
    `Backup of cboard: ${Object.keys(full.tables).length} tables, ${rows} rows, ` +
      `latest migration ${full.latestMigration}, server ${full.serverVersion}.`,
    `Encrypted file: ${full.bytes} bytes, sha256 ${full.sha256}.`,
  ].join("\n");
  console.log(summary);
  const stepSummary = process.env["GITHUB_STEP_SUMMARY"];
  if (stepSummary) appendFileSync(stepSummary, `${summary}\n`);
});
