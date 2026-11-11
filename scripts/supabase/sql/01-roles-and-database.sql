-- cboard on Supabase, step 1: roles and the separate `cboard` database.
-- Run as `postgres` while connected to the `postgres` database. The verifier placeholders are
-- filled by `npm run supabase:setup` (SCRAM-SHA-256 verifiers, never plaintext), which also
-- writes each part below as its own file (01a, 01b, 01c) for tools that run one statement per call.
--
-- Run the three parts ONE AT A TIME. Part b is CREATE DATABASE, which cannot run inside a
-- transaction block (a tool that wraps a multi-statement script in BEGIN/COMMIT fails).
-- Parts a and c are transactional and idempotent; part b is not (it errors if the database
-- exists, which is harmless on a re-run). Each part is safe to run on its own.
-- The `-- @part` markers are read by scripts/supabase/lib.js (splitParts).

-- @part 01a-roles
-- Roles. Match scripts/start.js: no superuser, no BYPASSRLS, no inherited memberships.
DO $roles$
DECLARE
  spec record;
BEGIN
  FOR spec IN
    SELECT * FROM (VALUES
      ('cboard_migrator', '{{MIGRATOR_VERIFIER}}'),
      ('cboard_runtime', '{{RUNTIME_VERIFIER}}'),
      ('cboard_readonly', '{{READONLY_VERIFIER}}')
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
  -- cboard_readonly is for the owner's and agents' read-only checks of production data. Its
  -- table grants are SELECT only (scripts/supabase/lib.js READONLY_GRANTS_SQL, applied on every
  -- migrate); these settings keep it small and read-only by default. It must exist before a
  -- backup is restored, because the dump carries its grants (pg_restore --exit-on-error).
  EXECUTE 'ALTER ROLE cboard_readonly CONNECTION LIMIT 2';
  EXECUTE 'ALTER ROLE cboard_readonly SET default_transaction_read_only = on';
  EXECUTE 'ALTER ROLE cboard_readonly SET statement_timeout = ''15s''';
  EXECUTE 'ALTER ROLE cboard_readonly SET idle_in_transaction_session_timeout = ''30s''';
  -- CREATE DATABASE ... OWNER needs SET on the owner role. Supabase's `postgres` is not a
  -- superuser, so give it that for part b only (part c removes it again).
  EXECUTE 'GRANT cboard_migrator TO CURRENT_USER WITH SET TRUE, INHERIT FALSE';
END
$roles$;

-- @part 01b-create-database
-- The database. Not idempotent; must be its own statement outside any transaction.
CREATE DATABASE cboard OWNER cboard_migrator;

-- @part 01c-database-grants
-- Database-level access, then drop the temporary membership. Only the runtime and read-only
-- roles may connect besides the owner; PUBLIC (and so anon/authenticated) may not.
-- These two statements must run AS the database owner: with INHERIT FALSE the creator does not
-- act as cboard_migrator, and PostgreSQL then ignores the REVOKE/GRANT with only a warning. So
-- 01c must run while the membership granted by 01a still exists (SET ROLE fails once it is gone).
-- If it is gone, run these two statements as cboard_migrator; scripts/supabase/migrate.js also
-- applies them first thing, so a migrate run heals the grants either way.
SET ROLE cboard_migrator;
REVOKE ALL ON DATABASE cboard FROM PUBLIC;
GRANT CONNECT ON DATABASE cboard TO cboard_runtime;
GRANT CONNECT ON DATABASE cboard TO cboard_readonly;
RESET ROLE;
DO $membership$
BEGIN
  IF EXISTS (SELECT 1 FROM pg_auth_members m JOIN pg_roles r ON r.oid = m.roleid
              WHERE r.rolname = 'cboard_migrator'
                AND m.member = (SELECT oid FROM pg_roles WHERE rolname = current_user)) THEN
    EXECUTE 'REVOKE cboard_migrator FROM CURRENT_USER';
  END IF;
END
$membership$;
