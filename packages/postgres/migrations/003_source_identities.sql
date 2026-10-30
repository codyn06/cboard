-- Source identities (SRC dedupe), snapshot raw content and structure, and the ingestion
-- request ledger. Runs in migrate.ts's per-migration transaction with its history row.
--
-- The backfill derives identities from each source's HEAD revision and never picks a winner:
-- if any raw identifier is invalid or two sources claim the same normalized identity, the
-- whole migration aborts with a deterministic JSON report (Mig003Report) in DETAIL and
-- nothing is written. `npm run migrate -- --check 003` builds the identical report read-only.

-- Percent-encodes ASCII controls, space, ", <, >, the `extra` characters (WHATWG path or
-- special-query set) and every non-ASCII character (UTF-8, uppercase hex); existing %XX
-- escapes are untouched. Mirrors encodeUrlPart in packages/contracts/src/identity.ts.
CREATE FUNCTION cboard_encode_url_part(s text, extra text) RETURNS text
  LANGUAGE plpgsql IMMUTABLE STRICT AS $fn$
DECLARE
  out text := '';
  c text;
  cp int;
  bytes bytea;
BEGIN
  FOR i IN 1..length(s) LOOP
    c := substr(s, i, 1);
    cp := ascii(c);
    IF cp <= 32 OR cp = 127 OR c IN ('"', '<', '>') OR strpos(extra, c) > 0 THEN
      out := out || '%' || upper(lpad(to_hex(cp), 2, '0'));
    ELSIF cp > 127 THEN
      bytes := convert_to(c, 'UTF8');
      FOR j IN 0..octet_length(bytes) - 1 LOOP
        out := out || '%' || upper(lpad(to_hex(get_byte(bytes, j)), 2, '0'));
      END LOOP;
    ELSE
      out := out || c;
    END IF;
  END LOOP;
  RETURN out;
END
$fn$;

-- Normalization. Must match packages/contracts/src/identity.ts on
-- tests/fixtures/identity-vectors.json (see the rules documented there).
CREATE FUNCTION cboard_normalize_identity(scheme text, raw text) RETURNS text
  LANGUAGE plpgsql IMMUTABLE STRICT AS $fn$
DECLARE
  v text;
  m text[];
  a text[];
  b bytea := ''::bytea;
  tok text;
  host text;
  port text := '';
  n int;
  lo constant text := 'abcdefghijklmnopqrstuvwxyz';
  up constant text := 'ABCDEFGHIJKLMNOPQRSTUVWXYZ';
BEGIN
  IF length(raw) > 8192 THEN RETURN NULL; END IF;
  v := regexp_replace(raw, '^[ \t\r\n\f\v]+|[ \t\r\n\f\v]+$', '', 'g');
  IF scheme = 'doi' THEN
    v := regexp_replace(v, '^(doi:|https?://(dx\.)?doi\.org/)', '', 'i');
    IF regexp_replace(v, '%[0-9A-Fa-f]{2}', '', 'g') ~ '%' THEN
      RETURN NULL;
    END IF;
    FOR tok IN SELECT (regexp_matches(v, '%[0-9A-Fa-f]{2}|[^%]+', 'g'))[1] LOOP
      b := b || CASE WHEN left(tok, 1) = '%' THEN decode(substr(tok, 2), 'hex')
                     ELSE convert_to(tok, 'UTF8') END;
    END LOOP;
    BEGIN
      v := convert_from(b, 'UTF8');
    EXCEPTION WHEN OTHERS THEN
      RETURN NULL; -- invalid UTF-8 or a decoded NUL
    END;
    v := translate(v, up, lo);
    IF v !~ '^10\.[0-9]{4,9}/[\s\S]+$' THEN RETURN NULL; END IF;
    v := replace(v, '%', '%25');
    v := replace(v, ' ', '%20');
    v := replace(v, E'\t', '%09');
    v := replace(v, E'\n', '%0a');
    v := replace(v, E'\r', '%0d');
    v := replace(v, E'\f', '%0c');
    v := replace(v, E'\v', '%0b');
    RETURN v;
  ELSIF scheme = 'arxiv' THEN
    v := regexp_replace(v, '^(arxiv:|https?://(www\.)?arxiv\.org/(abs|pdf)/)', '', 'i');
    v := regexp_replace(v, '\.pdf$', '', 'i');
    v := regexp_replace(v, 'v[0-9]+$', '');
    IF v ~ '^[0-9]{4}\.[0-9]{4,5}$' THEN RETURN v; END IF;
    m := regexp_match(v, '^([A-Za-z-]+)(\.[A-Z]{2})?/([0-9]{7})$');
    IF m IS NULL THEN RETURN NULL; END IF;
    RETURN translate(m[1], up, lo) || coalesce(m[2], '') || '/' || m[3];
  ELSIF scheme = 'url' THEN
    v := regexp_replace(v, '[\t\n\r]', '', 'g');
    m := regexp_match(v, '^(https?)://([^/?#]*)([^?#]*)(\?[^#]*)?(#[\s\S]*)?$', 'i');
    IF m IS NULL THEN RETURN NULL; END IF;
    tok := translate(m[1], up, lo);
    a := regexp_match(m[2],
      '^(?:[^@]*@)*(\[[0-9A-Fa-f:.]+\]|[A-Za-z0-9._~!$&''()*+,;=%-]+)(:([0-9]{0,5}))?$');
    IF a IS NULL THEN RETURN NULL; END IF;
    host := translate(a[1], up, lo);
    IF a[3] IS NOT NULL AND a[3] <> '' THEN
      n := a[3]::int;
      IF n > 65535 THEN RETURN NULL; END IF;
      IF NOT ((tok = 'http' AND n = 80) OR (tok = 'https' AND n = 443)) THEN
        port := ':' || n::text;
      END IF;
    END IF;
    RETURN tok || '://' || host || port
      || cboard_encode_url_part(CASE WHEN m[3] = '' THEN '/' ELSE m[3] END, '^`{}')
      || cboard_encode_url_part(coalesce(m[4], ''), '''');
  END IF;
  RETURN NULL;
END
$fn$;

CREATE TABLE source_identities (
  workspace_id uuid NOT NULL,
  scheme text NOT NULL CHECK (scheme IN ('doi', 'arxiv', 'url')),
  value text NOT NULL CHECK (value <> ''),
  source_id uuid NOT NULL,
  origin text NOT NULL CHECK (origin IN ('operation', 'migration_003')),
  created_operation_id uuid NOT NULL,
  PRIMARY KEY (workspace_id, scheme, value),
  FOREIGN KEY (workspace_id, source_id) REFERENCES source_heads (workspace_id, id)
    DEFERRABLE INITIALLY DEFERRED,
  FOREIGN KEY (workspace_id, created_operation_id)
    REFERENCES operations (workspace_id, operation_id) DEFERRABLE INITIALLY DEFERRED
);
GRANT SELECT, INSERT ON source_identities TO cboard_runtime;

CREATE INDEX source_snapshots_by_hash ON source_snapshots (workspace_id, content_hash);

ALTER TABLE source_snapshots
  ADD COLUMN locator jsonb,
  ADD COLUMN raw_content bytea CHECK (octet_length(raw_content) <= 5242880),
  ADD COLUMN structure jsonb,
  ADD COLUMN parse_issues jsonb;

CREATE TABLE ingestion_requests (
  workspace_id uuid NOT NULL,
  principal_id uuid NOT NULL,
  idempotency_key text NOT NULL,
  request_fingerprint text NOT NULL,
  operation_id uuid NOT NULL,
  state text NOT NULL CHECK (state IN ('claimed', 'frozen', 'committed', 'failed')),
  lease_token uuid,
  lease_expires_at timestamptz,
  frozen_envelope jsonb,
  frozen_raw_content bytea CHECK (octet_length(frozen_raw_content) <= 5242880),
  failure jsonb,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (workspace_id, principal_id, idempotency_key),
  CHECK ((state IN ('frozen', 'committed')) = (frozen_envelope IS NOT NULL)),
  CHECK ((state = 'failed') = (failure IS NOT NULL)),
  CHECK ((state = 'claimed') = (lease_token IS NOT NULL AND lease_expires_at IS NOT NULL)),
  CHECK (state = 'claimed' OR (lease_token IS NULL AND lease_expires_at IS NULL)),
  CHECK (frozen_raw_content IS NULL OR frozen_envelope IS NOT NULL)
);
GRANT SELECT, INSERT, UPDATE ON ingestion_requests TO cboard_runtime;

-- A claim is taken over only while claimed; a frozen envelope and its raw bytes are final;
-- committed and failed rows are terminal except updated_at.
CREATE FUNCTION ingestion_requests_guard() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  IF NEW.workspace_id <> OLD.workspace_id OR NEW.principal_id <> OLD.principal_id
     OR NEW.idempotency_key <> OLD.idempotency_key
     OR NEW.request_fingerprint <> OLD.request_fingerprint
     OR NEW.operation_id <> OLD.operation_id OR NEW.created_at <> OLD.created_at THEN
    RAISE EXCEPTION 'ingestion request identity columns are immutable'
      USING ERRCODE = 'integrity_constraint_violation';
  END IF;
  IF OLD.state IN ('committed', 'failed') THEN
    IF to_jsonb(NEW) - 'updated_at' IS DISTINCT FROM to_jsonb(OLD) - 'updated_at' THEN
      RAISE EXCEPTION 'ingestion request in state % is terminal', OLD.state
        USING ERRCODE = 'integrity_constraint_violation';
    END IF;
  ELSIF OLD.state = 'frozen' THEN
    IF NEW.state NOT IN ('frozen', 'committed')
       OR NEW.frozen_envelope IS DISTINCT FROM OLD.frozen_envelope
       OR NEW.frozen_raw_content IS DISTINCT FROM OLD.frozen_raw_content THEN
      RAISE EXCEPTION 'a frozen ingestion request may only advance to committed'
        USING ERRCODE = 'integrity_constraint_violation';
    END IF;
  ELSIF NEW.state NOT IN ('claimed', 'frozen', 'failed') THEN
    RAISE EXCEPTION 'a claimed ingestion request may only stay claimed, freeze or fail'
      USING ERRCODE = 'integrity_constraint_violation';
  END IF;
  RETURN NEW;
END $$;
CREATE TRIGGER ingestion_requests_guard BEFORE UPDATE ON ingestion_requests
  FOR EACH ROW EXECUTE FUNCTION ingestion_requests_guard();

-- Backfill from each source's HEAD revision. Candidates come from identifiers.doi,
-- identifiers.arxiv and a url locator, plus the DOI / arXiv id extracted from a recognized
-- doi.org / arxiv.org locator (query and fragment ignored). Every candidate whose
-- normalization is NULL is an "invalid" issue carrying its provenance in `field`; an
-- ordinary URL with no embedded identifier yields no issue.
DO $mig$
DECLARE
  total int;
  report jsonb;
BEGIN
  CREATE TEMP TABLE mig003_candidates ON COMMIT DROP AS
  WITH heads AS (
    SELECT s.workspace_id, s.id AS source_id, s.revision, s.locator, s.identifiers,
           s.created_operation_id
    FROM source_heads h
    JOIN sources s ON s.workspace_id = h.workspace_id AND s.id = h.id AND s.revision = h.revision
  ), direct AS (
    SELECT workspace_id, source_id, revision, created_operation_id, 'doi'::text AS scheme,
           'identifiers.doi'::text AS field, regexp_replace(identifiers->>'doi', '^([ \t\r\n\f\v]*https?://)[^/?#]*@', '\1***@', 'i') AS raw, identifiers->>'doi' AS input
    FROM heads WHERE jsonb_typeof(identifiers->'doi') = 'string'
    UNION ALL
    SELECT workspace_id, source_id, revision, created_operation_id, 'arxiv', 'identifiers.arxiv',
           regexp_replace(identifiers->>'arxiv', '^([ \t\r\n\f\v]*https?://)[^/?#]*@', '\1***@', 'i'), identifiers->>'arxiv'
    FROM heads WHERE jsonb_typeof(identifiers->'arxiv') = 'string'
    UNION ALL
    SELECT workspace_id, source_id, revision, created_operation_id, 'url', 'locator.value',
           regexp_replace(locator->>'value', '^([ \t\r\n\f\v]*https?://)[^/?#]*@', '\1***@', 'i'), locator->>'value'
    FROM heads WHERE locator->>'kind' = 'url' AND jsonb_typeof(locator->'value') = 'string'
  ), based AS (
    SELECT workspace_id, source_id, revision, created_operation_id, raw,
           regexp_replace(regexp_replace(input, '^[ \t\r\n\f\v]+|[ \t\r\n\f\v]+$', '', 'g'),
                          '[?#].*$', '') AS base
    FROM direct WHERE field = 'locator.value'
  ), derived AS (
    SELECT workspace_id, source_id, revision, created_operation_id, 'doi'::text AS scheme,
           'locator.value#doi'::text AS field, raw, base AS input
    FROM based WHERE base ~* '^https?://(dx\.)?doi\.org/'
    UNION ALL
    SELECT workspace_id, source_id, revision, created_operation_id, 'arxiv', 'locator.value#arxiv', raw, base
    FROM based WHERE base ~* '^https?://(www\.)?arxiv\.org/(abs|pdf)/'
  ), all_rows AS (
    SELECT * FROM direct UNION ALL SELECT * FROM derived
  )
  SELECT workspace_id, source_id, revision, created_operation_id, scheme, field, raw,
         cboard_normalize_identity(scheme, input) AS normalized
  FROM all_rows;

  CREATE TEMP TABLE mig003_issues ON COMMIT DROP AS
  SELECT DISTINCT 'invalid'::text AS kind, workspace_id, scheme, raw AS sort_key,
         field AS sort_field, source_id AS first_source,
         jsonb_build_object('kind', 'invalid', 'workspace_id', workspace_id, 'scheme', scheme,
                            'field', field, 'raw', raw, 'source_id', source_id) AS issue
  FROM mig003_candidates WHERE normalized IS NULL
  UNION ALL
  SELECT 'ambiguous', workspace_id, scheme, normalized, '',
         (array_agg(source_id ORDER BY source_id::text COLLATE "C"))[1],
         jsonb_build_object('kind', 'ambiguous', 'workspace_id', workspace_id, 'scheme', scheme,
                            'normalized', normalized,
                            'claimants', jsonb_agg(
                              jsonb_build_object('source_id', source_id, 'revision', revision,
                                                 'field', field, 'raw', raw)
                              ORDER BY source_id::text COLLATE "C", field COLLATE "C",
                                       raw COLLATE "C"))
  FROM (SELECT DISTINCT workspace_id, scheme, normalized, source_id, revision, field, raw
        FROM mig003_candidates WHERE normalized IS NOT NULL) d
  GROUP BY workspace_id, scheme, normalized HAVING count(DISTINCT source_id) > 1;

  SELECT count(*) INTO total FROM mig003_issues;
  IF total > 0 THEN
    report := jsonb_build_object(
      'issue_count', total,
      'issues', (SELECT coalesce(jsonb_agg(issue ORDER BY workspace_id::text COLLATE "C",
                   kind COLLATE "C", scheme COLLATE "C", sort_key COLLATE "C",
                   sort_field COLLATE "C", first_source::text COLLATE "C"), '[]'::jsonb)
                 FROM (SELECT * FROM mig003_issues
                       ORDER BY workspace_id::text COLLATE "C", kind COLLATE "C",
                                scheme COLLATE "C", sort_key COLLATE "C",
                                sort_field COLLATE "C", first_source::text COLLATE "C"
                       LIMIT 100) first_100),
      'truncated', total > 100);
    RAISE EXCEPTION 'migration 003: source identity repair required' USING DETAIL = report::text;
  END IF;

  INSERT INTO source_identities
    (workspace_id, scheme, value, source_id, origin, created_operation_id)
  SELECT DISTINCT workspace_id, scheme, normalized, source_id, 'migration_003',
         created_operation_id
  FROM mig003_candidates WHERE normalized IS NOT NULL;
END
$mig$;
