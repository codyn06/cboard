-- cboard on Supabase, step 2: Data API lockdown. Idempotent, one transaction, safe when the
-- Supabase roles are missing (plain Postgres) and when the caller lacks rights over some owner.
--
-- Applied twice: as `postgres` in the `postgres` database (default privileges Supabase grants to
-- anon/authenticated/service_role on every new public object), and as `cboard_migrator` in the
-- `cboard` database (scripts/supabase/migrate.js does this after the migrations).
--
-- It only removes grants to anon/authenticated/service_role and function EXECUTE from PUBLIC.
-- It does not enable RLS: cboard_runtime does not own the tables and would be locked out.
DO $lockdown$
DECLARE
  api_role text;
  owner_role text;
  fn record;
BEGIN
  -- Default privileges, for the current role and for postgres/supabase_admin when the caller is
  -- a member of them (Supabase defines its grants FOR ROLE postgres and supabase_admin).
  FOR owner_role IN
    SELECT rolname::text FROM pg_roles
     WHERE (rolname = current_user::text OR rolname IN ('postgres', 'supabase_admin'))
       AND pg_has_role(current_user, oid, 'MEMBER')
  LOOP
    EXECUTE format('ALTER DEFAULT PRIVILEGES FOR ROLE %I REVOKE EXECUTE ON FUNCTIONS FROM PUBLIC', owner_role);
    EXECUTE format('ALTER DEFAULT PRIVILEGES FOR ROLE %I IN SCHEMA public REVOKE EXECUTE ON FUNCTIONS FROM PUBLIC', owner_role);
    FOR api_role IN SELECT rolname::text FROM pg_roles WHERE rolname IN ('anon', 'authenticated', 'service_role')
    LOOP
      EXECUTE format('ALTER DEFAULT PRIVILEGES FOR ROLE %I REVOKE ALL ON TABLES FROM %I', owner_role, api_role);
      EXECUTE format('ALTER DEFAULT PRIVILEGES FOR ROLE %I REVOKE ALL ON SEQUENCES FROM %I', owner_role, api_role);
      EXECUTE format('ALTER DEFAULT PRIVILEGES FOR ROLE %I REVOKE ALL ON FUNCTIONS FROM %I', owner_role, api_role);
      EXECUTE format('ALTER DEFAULT PRIVILEGES FOR ROLE %I IN SCHEMA public REVOKE ALL ON TABLES FROM %I', owner_role, api_role);
      EXECUTE format('ALTER DEFAULT PRIVILEGES FOR ROLE %I IN SCHEMA public REVOKE ALL ON SEQUENCES FROM %I', owner_role, api_role);
      EXECUTE format('ALTER DEFAULT PRIVILEGES FOR ROLE %I IN SCHEMA public REVOKE ALL ON FUNCTIONS FROM %I', owner_role, api_role);
    END LOOP;
  END LOOP;

  -- Grants that already exist.
  FOR api_role IN SELECT rolname::text FROM pg_roles WHERE rolname IN ('anon', 'authenticated', 'service_role')
  LOOP
    EXECUTE format('REVOKE ALL ON ALL TABLES IN SCHEMA public FROM %I', api_role);
    EXECUTE format('REVOKE ALL ON ALL SEQUENCES IN SCHEMA public FROM %I', api_role);
    EXECUTE format('REVOKE ALL ON ALL FUNCTIONS IN SCHEMA public FROM %I', api_role);
    EXECUTE format('REVOKE ALL ON SCHEMA public FROM %I', api_role);
  END LOOP;

  -- Existing function EXECUTE for PUBLIC, except extension members (pg_trgm and friends keep
  -- their own grants) and functions the caller has no right to change.
  FOR fn IN
    SELECT p.oid::regprocedure::text AS sig
      FROM pg_proc p
     WHERE p.pronamespace = 'public'::regnamespace
       AND pg_has_role(current_user, p.proowner, 'MEMBER')
       AND NOT EXISTS (SELECT 1 FROM pg_depend d
                        WHERE d.classid = 'pg_proc'::regclass AND d.objid = p.oid AND d.deptype = 'e')
  LOOP
    EXECUTE format('REVOKE EXECUTE ON ROUTINE %s FROM PUBLIC', fn.sig);
  END LOOP;
END
$lockdown$;
