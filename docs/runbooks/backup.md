# Backup and restore runbook

> **Retired (owner decision, 2026-12-24).** Hosted mode is no longer developed, and its code is not on
> `main`. The commands, scripts and workflows below exist only on the `production` branch. This page is
> kept until the last hosted service is shut down and its data is dealt with. GitHub runs
> schedules only from the default branch, so do not assume the weekly backup still runs.

Supabase Free keeps no backups. `.github/workflows/backup.yml` backs up the hosted `cboard`
database weekly on Sunday at 07:17 UTC, and on demand. The owner accepted up to seven days of
data loss on restore (decision 2026-11-14), assuming scheduled backups succeed.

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
- Not backed up: Supabase Auth (its `auth` schema in the `postgres` database). cboard keeps its own
  `users` and `auth_identities`, but each identity stores the Supabase user id (`sub`). After losing
  the project, every user signs in with a new `sub`, and `cboard_sign_in` refuses them because their
  email already has a Supabase identity. `npm run backup:relink` fixes that (see below).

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
   - It also rehearses the relink on the restored copy: it clears the identities, signs in with a
     fresh `sub` for one existing user and expects that user's existing id. The output line is
     `relink: PASS (N identities cleared; sign-in re-linked an existing user)`, `relink: FAIL`
     (exit code 1) or `relink: skipped (no users with a Supabase identity)`.
3. Add a line to the drill log below.

To restore for real into a new Supabase project:

1. Follow the setup in `scripts/supabase/README.md` (roles, empty `cboard` database).
2. Decrypt: `age -d -i <key> -o cboard.dump cboard.dump.age`.
3. Restore as the owner:
   `pg_restore --exit-on-error --no-owner --role=cboard_migrator -d "<migrator URL>" cboard.dump`.
4. Run `npm run supabase:migrate`. It reapplies the database grants, the lockdown and the grant
   check.
5. Run `npm run backup:relink -- --url "<migrator URL>" --yes`. It deletes every `supabase` row in
   `auth_identities` in one transaction and prints the count; users, memberships and data stay.
   Then each user signs in again with the same provider and email. Google and GitHub verify the
   email, and email sign-in is off by default (`CBOARD_AUTH_EMAIL_SIGNIN`), so this is the same
   trust as an invitation. The first sign-in with a new `sub` links it to the existing user; a
   second, different `sub` for that email is refused as before. Do it before announcing the site is
   back.
6. Delete the plaintext dump.

## Free-tier pausing (#52)

Source: Supabase KB
[Do Supabase projects pause when they're inactive?](https://supabase.com/kb/faqs/platform/free-project-pausing)
(updated 2026-10-27) and the
[docs](https://supabase.com/docs/guides/platform/free-project-pausing).

- A Free project with too little database activity over a week is paused. Opening the dashboard
  and real app requests count. A few requests a day is usually enough, but not guaranteed.
- Supabase sends a warning email about a week before. A paused project keeps its data.
- Restore with Dashboard, then the project, then **Resume project**. This is possible for up to
  1 year.
- Not documented: whether direct or pooler Postgres connections (what `backup.yml` makes) count as
  activity. We do not rely on them.

So `.github/workflows/keepalive.yml` requests `GET /healthz` of the hosted app once a day
(19:41 UTC, and on demand). `/healthz` runs `SELECT 1` through the app's pool, so each request
is a real app request that queries the database. It also wakes Render, and a failed run emails
the person who last changed the schedule. The URL is the repository variable `HOSTED_URL`, default
`https://cboard.example.com`.

GitHub disables schedules after 60 days without repository activity: `gh workflow enable keepalive.yml`.

If a pause warning email arrives anyway: open the Supabase dashboard (that counts as activity), run
`gh workflow run keepalive.yml`, and note it on #52.

## Weekly code history compaction (ADR 0003)

The last step of `backup.yml`, "Compact imported code history (ADR 0003)", runs only after the
backup and its upload succeeded (a failed backup skips it). As `cboard_migrator` it:

1. lists every project that is not archived and has compactable superseded importer-owned code
   revisions (the same read-only report as `compact-code-history.js --dry-run`);
2. picks the project's active `owner` (earliest-created user, then lowest user id) and calls
   `cboard_compact_code_history(owner, project, false)` in one transaction per project. A project
   without an active owner is reported as `skipped_no_owner`; archived projects are read-only and
   are not touched (counted in `archivedSkipped`);
3. runs plain `VACUUM (ANALYZE)` on `graph_nodes`, `graph_edges`, `graph_node_provenance` and
   `graph_edge_provenance` (no exclusive lock; freed space is reused, the files shrink only with a
   manual `VACUUM FULL`).

Run it by hand: `gh workflow run backup.yml` (a full backup, then compaction). With
`-f dry_run=true` the workflow does not dump; compaction only prints what it would do and writes
nothing (no receipt, no VACUUM).

Read the JSON in the step log: per project `status` (`compacted`, `would_compact`,
`skipped_no_owner`, `failed`), `ownerId`, `counts` (`nodeRevisions`, `edgeRevisions`,
`boundaryRevision`, ...), then `vacuum`, `databaseBytesBefore`/`databaseBytesAfter` and `failed`.
The step exits non-zero if any project or the VACUUM failed; the other projects are still
attempted. It never prints the database URL or row content.

## Drill log

| Date | Backup run | Result | By |
| --- | --- | --- | --- |
| 2026-11-07 | [42403208874](https://github.com/codyn06/cboard/actions/runs/42403208874) (main `6450e4c`) | PASS: 62 tables, 51 rows, latest migration 009 | owner + Claude Code |
| 2026-11-11 | [42845723573](https://github.com/codyn06/cboard/actions/runs/42845723573) (main `69be7dd`) | PASS: 62 tables, 183804 rows, latest migration 010; relink PASS (1 identity cleared, sign-in re-linked an existing user) | owner + Claude Code |
