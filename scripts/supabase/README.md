# Supabase database setup

Creates the cboard roles and database on a Supabase project, runs the migrations through the
Supavisor pooler, removes the grants that would expose cboard through the Supabase Data API, and
checks that none came back. Design: `docs/research/hosting-and-deployment-2026-11.md` section 2
(Supabase) and section 4 item 1.

## Model

- A **separate database `cboard`** owned by `cboard_migrator`, next to Supabase's own `postgres`
  database. The Data API (PostgREST) only serves the `postgres` database, so cboard tables are
  never reachable there. `PUBLIC` has no access to `cboard`; only `cboard_runtime` may connect.
- Roles `cboard_migrator` (owns the schema) and `cboard_runtime` (app, DML only):
  `LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS NOINHERIT`, the same as
  `scripts/start.js`. Passwords reach SQL only as SCRAM-SHA-256 verifiers.
- Both roles connect through the Supavisor **session-mode** pooler (port 5432) as
  `<role>.<project-ref>` with `sslmode=verify-full` and Supabase's root CA. The direct host is
  IPv6-only on the free plan.
- No blanket RLS: `cboard_runtime` does not own the tables and would be locked out.

## Files

| File                              | Purpose                                                             |
| --------------------------------- | ------------------------------------------------------------------- |
| `scram.js`                        | SCRAM-SHA-256 verifier from a password (stdin in, verifier out)     |
| `generate-secrets.js`             | passwords, verifiers, session secret into `.local/supabase-roles.json` |
| `render-sql.js`                   | fills `sql/01` with the verifiers -> `.local/supabase-01a/01b/01c-*.sql` |
| `sql/01-roles-and-database.sql`   | roles, `CREATE DATABASE cboard`, database revokes                   |
| `sql/02-lockdown.sql`             | revokes `anon`/`authenticated`/`service_role`, default ACLs, PUBLIC function EXECUTE |
| `migrate.js`                      | migrations via the pooler, then lockdown and grant check in `cboard` |
| `check-grants.js`                 | CI check; `--sql` prints the query for an MCP or the SQL editor     |

## Owner steps (real project, in order)

1. **Generate secrets** (nothing is printed except verifiers and the file path):
   `npm run supabase:secrets`. This writes `.local/supabase-roles.json` (gitignored): the two
   passwords, their verifiers and a 48-byte session secret. It refuses to overwrite; `--force`
   rotates everything.
2. **Render and run the roles SQL.** `npm run supabase:setup` writes three files, one call each
   (plus the combined `supabase-01-roles-and-database.sql`): `.local/supabase-01a-roles.sql`,
   `.local/supabase-01b-create-database.sql`, `.local/supabase-01c-database-grants.sql`. Run
   them in that order as `postgres` against the `postgres` database (SQL editor, or the
   Supabase MCP), **one at a time**: `CREATE DATABASE` (01b) cannot run inside a transaction
   block, so a tool that wraps a whole script in `BEGIN`/`COMMIT` will fail. 01a is idempotent;
   01b is not (it errors harmlessly if the database exists). 01c does `SET ROLE cboard_migrator`
   for the database REVOKE/GRANT (as `postgres` with INHERIT FALSE they would otherwise be
   silently ignored, leaving PUBLIC with CONNECT), so it must run while the membership from 01a
   still exists: run 01a, 01b, 01c in order. If you run 01c later, it fails at `SET ROLE`; then
   run `REVOKE ALL ON DATABASE cboard FROM PUBLIC; GRANT CONNECT ON DATABASE cboard TO
   cboard_runtime;` as `cboard_migrator`, or just run step 5, which applies them first.
3. **Download the CA.** Dashboard -> Project Settings -> Database -> SSL configuration ->
   download the certificate. Keep the file outside the repo or under `.local/`.
4. **Find the pooler host.** Dashboard -> Connect -> Session pooler: `aws-<n>-<region>.pooler.supabase.com`.
5. **Migrate**, from a built checkout (`npm ci`):
   ```
   SUPABASE_PROJECT_REF=<ref> SUPABASE_POOLER_HOST=<host> SUPABASE_CA_CERT=<path-to-ca> \
     npm run supabase:migrate
   ```
   `SUPABASE_POOLER_PORT` is optional (integer 1-65535, default 5432).
   `npm run supabase:migrate -- --dry-run` only validates the inputs and prints masked URLs: it
   writes no file and does not connect. It refuses any URL without `sslmode=verify-full` and
   `sslrootcert`, logs URLs with the password masked, applies `sql/02-lockdown.sql` as
   `cboard_migrator` in `cboard`, and fails if the grant check finds anything there. A real run
   writes `.local/supabase-migrator-url.txt` and `.local/supabase-runtime-url.txt`. Errors are
   one short line, with no URL and no stack trace.
6. **Lock down the `postgres` database** (where Supabase grants to `anon`/`authenticated`/
   `service_role` by default): run `sql/02-lockdown.sql` as `postgres` against the `postgres`
   database (one transaction, idempotent, safe to repeat).
7. **Check the grants** in both databases. Through an MCP or the SQL editor:
   `node scripts/supabase/check-grants.js --sql` prints the query; no `FATAL` row is a pass.
   In `postgres` expect `WARNING` rows for `supabase_admin` default ACLs (see "Grant check");
   `cboard` must return none. From a shell:
   `CBOARD_GRANT_CHECK_URL=<url> npm run supabase:check-grants [-- --strict]` (exit 1 lists the
   offending objects). The `postgres` database needs a `postgres` login; the pooler user is
   `postgres.<project-ref>`.
8. **Turn the Data API off (owner step, dashboard only):** Project Settings -> Data API (or
   API Settings) -> disable the Data API. The lockdown is defence in depth; this closes the
   endpoint itself.

## Where each secret lives

| Secret                                | Location                                                         |
| ------------------------------------- | ---------------------------------------------------------------- |
| Plaintext passwords, session secret   | `.local/supabase-roles.json` on the owner's machine only         |
| Migrator URL                          | `.local/supabase-migrator-url.txt`, then a GitHub Actions secret; never on Render |
| Runtime URL                           | `.local/supabase-runtime-url.txt`, then the Render environment (database URL)     |
| Session secret                        | `sessionSecret` in the JSON, then the Render environment         |
| Verifiers                             | not secret in the sense passwords are, but keep them in `.local/` |

Rotate a role: `npm run supabase:secrets -- --force`, `npm run supabase:setup`, run part 01a
only (it rotates the passwords of existing roles), rerun step 5 (migrations are idempotent and
rewrite the URL files), and update GitHub/Render.

File permissions: the secret and URL files are written with mode 0600 and `chmod`ed again if they
already existed. On Windows there are no POSIX mode bits, so these files rely on the ACL of your
user profile (keep the repository inside it).

## Grant check

Run `npm run supabase:check-grants` with `CBOARD_GRANT_CHECK_URL` set to a login that can read
the catalogs (any role can). Findings are listed with a `severity` column (also in the `--sql`
output).

FATAL (exit 1), all in schema `public`:

- any privilege on a table, sequence, view or column granted to `anon`/`authenticated`/
  `service_role`, or any privilege on a relation or column granted to `PUBLIC`;
- any function privilege granted to those roles, and EXECUTE granted to `PUBLIC` on any
  non-extension function (extension members keep their own grants);
- any privilege on schema `public` for those roles, and `CREATE` on it for `PUBLIC`;
- the current database's own ACL: anything granted to `PUBLIC` (a NULL ACL means the default
  CONNECT/TEMPORARY for PUBLIC, so it counts) or CONNECT and the like to an API role. This is
  FATAL when the login is a member of the database owner, otherwise a WARNING (on `postgres`
  the owner is `supabase_admin`);
- any default ACL (tables, sequences, functions, types, schemas) granting to those roles, or
  granting function EXECUTE to `PUBLIC`, when it is owned by a role the connected login is a
  member of.

WARNING (listed, exit 0; fatal with `--strict`): the same default ACLs when they are owned by a
role the login cannot act for. On Supabase that is `supabase_admin`, and `postgres` is not a
member of it, so those entries cannot be cleared by this setup. They only affect objects that
`supabase_admin` itself creates in `postgres.public`; cboard data lives in the separate `cboard`
database, where the check must report nothing at all (`migrate.js` fails on any finding there,
warnings included). Turning the Data API off (step 8) neutralises them.

`sql/02-lockdown.sql` revokes everything above that the caller is entitled to revoke, except the
database ACL, which belongs to 01c and to `migrate.js` (it runs the owner's REVOKE/GRANT first).
Not checked: grants outside `public`, RLS settings, and grants to roles other than these three.

## Verified on the live project

- Supavisor routes `cboard_migrator.<ref>` to the `cboard` database over `sslmode=verify-full`
  with the Supabase root CA (session pooler, `aws-1-us-west-2`).
- `postgres` is not a superuser and holds the temporary `cboard_migrator` membership
  (`WITH SET TRUE, INHERIT FALSE`) from 01a; `CREATE DATABASE ... OWNER` works with it, and 01c
  removes it again. With INHERIT FALSE it does not act as the owner, which is why the database
  REVOKE/GRANT use `SET ROLE` (found on the live run: they were silently ignored before).

## Still unverified

- A second `postgres` login or a re-run of 01c after the membership is gone: 01c then needs the
  `cboard_migrator` fallback above.
