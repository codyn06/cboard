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
| `render-sql.js`                   | fills `sql/01` with the verifiers -> `.local/supabase-01-...sql`    |
| `sql/01-roles-and-database.sql`   | roles, `CREATE DATABASE cboard`, database revokes                   |
| `sql/02-lockdown.sql`             | revokes `anon`/`authenticated`/`service_role`, default ACLs, PUBLIC function EXECUTE |
| `migrate.js`                      | migrations via the pooler, then lockdown and grant check in `cboard` |
| `check-grants.js`                 | CI check; `--sql` prints the query for an MCP or the SQL editor     |

## Owner steps (real project, in order)

1. **Generate secrets** (nothing is printed except verifiers and the file path):
   `npm run supabase:secrets`. This writes `.local/supabase-roles.json` (gitignored): the two
   passwords, their verifiers and a 48-byte session secret. It refuses to overwrite; `--force`
   rotates everything.
2. **Render and run the roles SQL.** `npm run supabase:setup` writes
   `.local/supabase-01-roles-and-database.sql`. Run it as `postgres` against the `postgres`
   database (SQL editor, or the Supabase MCP). Run the **three statements one at a time**:
   `CREATE DATABASE` cannot run inside a transaction block, so a tool that wraps a whole script
   in `BEGIN`/`COMMIT` will fail. Statement 1 (roles) and 3 (revokes) are idempotent; 2 is not
   (it errors harmlessly if the database exists).
3. **Download the CA.** Dashboard -> Project Settings -> Database -> SSL configuration ->
   download the certificate. Keep the file outside the repo or under `.local/`.
4. **Find the pooler host.** Dashboard -> Connect -> Session pooler: `aws-<n>-<region>.pooler.supabase.com`.
5. **Migrate**, from a built checkout (`npm ci`):
   ```
   SUPABASE_PROJECT_REF=<ref> SUPABASE_POOLER_HOST=<host> SUPABASE_CA_CERT=<path-to-ca> \
     npm run supabase:migrate
   ```
   `npm run supabase:migrate -- --dry-run` only builds the URLs. It refuses any URL without
   `sslmode=verify-full` and `sslrootcert`, logs URLs with the password masked, applies
   `sql/02-lockdown.sql` as `cboard_migrator` in `cboard`, and fails if the grant check finds
   anything there. It writes `.local/supabase-migrator-url.txt` and
   `.local/supabase-runtime-url.txt`.
6. **Lock down the `postgres` database** (where Supabase grants to `anon`/`authenticated`/
   `service_role` by default): run `sql/02-lockdown.sql` as `postgres` against the `postgres`
   database (one transaction, idempotent, safe to repeat).
7. **Check the grants** in both databases. Through an MCP or the SQL editor:
   `node scripts/supabase/check-grants.js --sql` prints the query; an empty result is a pass.
   From a shell: `CBOARD_GRANT_CHECK_URL=<url> npm run supabase:check-grants` (exit 1 lists the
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

Rotate a role: `npm run supabase:secrets -- --force`, rerun step 2 statement 1 only, rerun step 5
(dry-run is enough to regenerate URLs), and update GitHub/Render.

## CI grant check

Run `npm run supabase:check-grants` with `CBOARD_GRANT_CHECK_URL` set to a login that can read
the catalogs (any role can). It fails when, in schema `public`, any table, sequence, column,
function or schema privilege goes to `anon`/`authenticated`/`service_role`, when any default ACL
does the same (or grants function EXECUTE to PUBLIC), or when a non-extension function is
executable by PUBLIC.

## Open points to verify on the real project

- Supavisor must route `<role>.<ref>` to a non-`postgres` database (`/cboard` in the URL).
- `postgres` on Supabase is not a superuser; step 2 relies on it creating the roles, granting
  itself `SET` on `cboard_migrator` for `CREATE DATABASE ... OWNER`, and then dropping that.
- Default ACLs that `supabase_admin` owns can only be altered by `supabase_admin`; the check
  reports them if they remain.
