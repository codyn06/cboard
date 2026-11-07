# Backup and restore runbook

Supabase Free keeps no backups. `.github/workflows/backup.yml` backs up the hosted `cboard`
database every night at 07:17 UTC, and on demand.

## What a backup is

- `pg_dump --format=custom` of the `cboard` database, run as `cboard_migrator` (the owner of every
  object) through the session pooler with `sslmode=verify-full`. The dump keeps owners, grants and
  triggers.
- The dump and its manifest come from one exported `REPEATABLE READ` snapshot, so the manifest's
  row counts describe exactly what the dump contains.
- The dump is encrypted with [age](https://age-encryption.org) to the public key in the repository
  **variable** `BACKUP_AGE_RECIPIENT`. The private key never enters GitHub, so neither a leaked
  artifact nor a leaked repository secret can decrypt a backup. The plaintext dump only exists in
  a temporary directory on the runner and is removed.
- The artifact `cboard-backup-<run id>-<attempt>` holds `cboard.dump.age` and `manifest.json`.
  The manifest has no data, only: time, commit, `pg_dump` and server versions, latest migration,
  exact row counts per table, and the size and sha256 of the encrypted file. Artifacts are kept
  **30 days**.
- Not backed up: Supabase's own `postgres` database (Auth users). After losing the project, people
  sign in again and get new Supabase user ids.

The job reuses the secrets of `deploy.yml` (see [release.md](release.md#secrets-repository-level)).
Its only new input is `BACKUP_AGE_RECIPIENT`.

## One-time setup (owner)

1. Install age: `winget install FiloSottile.age`, then open a new terminal.
2. Create the key **outside the repository**: `age-keygen -o <offline path>/cboard-backup.key`.
   The command prints the public key (`age1...`). Keep the key file in your password manager and
   in one more offline place. Without it, no backup can be restored.
3. Store the public key. It is not secret, so passing it on the command line is fine:
   `gh variable set BACKUP_AGE_RECIPIENT --body age1...`
4. Run it once: `gh workflow run backup.yml`, then `gh run watch`. Optional first check:
   `gh workflow run backup.yml -f dry_run=true` validates the inputs without connecting.

A failed scheduled run emails the person who last changed the workflow's schedule. GitHub
disables schedules after 60 days without repository activity. Re-enable it with
`gh workflow enable backup.yml`.

## Restore drill (and real restores)

1. `gh run list -w backup.yml`, then `gh run download <run id> -D <empty dir>`.
2. `npm run backup:restore-drill -- <dir>/cboard.dump.age <dir>/manifest.json --identity <key file>`.
   This needs PostgreSQL 17 binaries (`CBOARD_PG_BIN`, or the standard Windows install) and
   `age` on `PATH` (or `AGE_BIN`).
   - It checks the sha256 against the manifest and decrypts into a temporary directory.
   - It restores into a brand-new disposable PostgreSQL. Supabase role names that appear in the
     grants are created there as NOLOGIN stand-ins.
   - It compares row counts and migrations with the manifest, prints **PASS** or the
     differences, and removes everything.
3. Add a line to the drill log below.

To restore for real into a new Supabase project:

1. Follow the setup in `scripts/supabase/README.md` (roles, empty `cboard` database).
2. Decrypt: `age -d -i <key> -o cboard.dump cboard.dump.age`.
3. Restore as the owner:
   `pg_restore --exit-on-error --no-owner --role=cboard_migrator -d "<migrator URL>" cboard.dump`.
4. Run `npm run supabase:migrate`. It reapplies the database grants, the lockdown and the grant
   check.
5. Delete the plaintext dump.

## Drill log

| Date | Backup run | Result | By |
| --- | --- | --- | --- |
| 2026-11-07 | [42403208874](https://github.com/codyn06/cboard/actions/runs/42403208874) (main `6450e4c`) | PASS: 62 tables, 51 rows, latest migration 009 | owner + Claude Code |
