-- cboard on Supabase, step 1: roles and the separate `cboard` database.
-- Run as `postgres` while connected to the `postgres` database. The verifier placeholders are
-- filled by `npm run supabase:setup -- render` (SCRAM-SHA-256 verifiers, never plaintext).
--
-- Run the three statements below ONE AT A TIME. Statement 2 is CREATE DATABASE, which cannot run
-- inside a transaction block (a tool that wraps a multi-statement script in BEGIN/COMMIT fails).
-- Statements 1 and 3 are transactional and idempotent; statement 2 is not (it errors if the
-- database exists, which is harmless on a re-run).

-- 1. Roles. Match scripts/start.js: no superuser, no BYPASSRLS, no inherited memberships.
DO $roles$
DECLARE
  spec record;
BEGIN
  FOR spec IN
    SELECT * FROM (VALUES
      ('cboard_migrator', '{{MIGRATOR_VERIFIER}}'),
      ('cboard_runtime', '{{RUNTIME_VERIFIER}}')
    ) AS t(name, verifier)
  LOOP
    IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = spec.name) THEN
      EXECUTE format(
        'CREATE ROLE %I LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS NOINHERIT PASSWORD %L',
        spec.name, spec.verifier);
    ELSE
      -- A non-superuser cannot restate attributes such as NOSUPERUSER, so a re-run only rotates
      -- the password and refuses a role whose attributes were changed by hand.
      IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = spec.name AND
                 (rolsuper OR rolcreatedb OR rolcreaterole OR rolreplication OR rolbypassrls
                  OR NOT rolcanlogin OR rolinherit)) THEN
        RAISE EXCEPTION 'role % exists with unexpected attributes; fix or drop it first', spec.name;
      END IF;
      EXECUTE format('ALTER ROLE %I PASSWORD %L', spec.name, spec.verifier);
    END IF;
  END LOOP;
  -- CREATE DATABASE ... OWNER needs SET on the owner role. Supabase's `postgres` is not a
  -- superuser, so give it that for the next statement only (statement 3 removes it again).
  EXECUTE 'GRANT cboard_migrator TO CURRENT_USER WITH SET TRUE, INHERIT FALSE';
END
$roles$;

-- 2. The database. Not idempotent; must be its own statement outside any transaction.
CREATE DATABASE cboard OWNER cboard_migrator;

-- 3. Database-level access, then drop the temporary membership. Only the runtime role may
--    connect besides the owner; PUBLIC (and so anon/authenticated) may not.
REVOKE ALL ON DATABASE cboard FROM PUBLIC;
GRANT CONNECT ON DATABASE cboard TO cboard_runtime;
REVOKE cboard_migrator FROM CURRENT_USER;
