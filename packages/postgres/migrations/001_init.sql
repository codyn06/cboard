-- Phase 0 schema: typed append-only tables per record kind plus mutable head pointers (D4).
-- Every key is scoped by workspace_id; client-allocated IDs are never assumed globally unique
-- (isolation). Cross-kind references are real foreign keys, deferred so one transaction can
-- create both ends. Runtime role: INSERT/SELECT everywhere, UPDATE only heads and sequences,
-- no DELETE or TRUNCATE (INV-1, EV-03, INV-2).

DO $$ BEGIN
  IF NOT EXISTS (SELECT FROM pg_roles WHERE rolname = 'cboard_runtime') THEN
    RAISE EXCEPTION 'role cboard_runtime must be provisioned before migrating';
  END IF;
END $$;

CREATE TABLE workspace_members (
  workspace_id uuid NOT NULL,
  principal_id uuid NOT NULL,
  kind text NOT NULL CHECK (kind IN ('human', 'agent')),
  removed_at timestamptz,
  PRIMARY KEY (workspace_id, principal_id)
);

CREATE TABLE workspace_sequences (
  workspace_id uuid PRIMARY KEY,
  last_sequence bigint NOT NULL
);

CREATE TABLE commits (
  workspace_id uuid NOT NULL,
  id uuid NOT NULL,
  sequence bigint NOT NULL,
  operation_ids uuid[] NOT NULL,
  actor jsonb NOT NULL,
  on_behalf_of uuid NOT NULL,
  job_id uuid,
  authority_ref jsonb,
  effect text NOT NULL CHECK (effect IN ('active_graph', 'governance', 'presentation')),
  created_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (workspace_id, id),
  UNIQUE (workspace_id, sequence)
);

CREATE TABLE operations (
  workspace_id uuid NOT NULL,
  operation_id uuid NOT NULL,
  actor_id uuid NOT NULL,
  idempotency_key text,
  request_digest text,
  name text NOT NULL,
  outcome text NOT NULL CHECK (outcome IN ('ACCEPTED', 'REJECTED', 'CONFLICTED')),
  receipt jsonb NOT NULL,
  commit_id uuid,
  parent_operation_id uuid,
  envelope jsonb NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (workspace_id, operation_id),
  FOREIGN KEY (workspace_id, commit_id) REFERENCES commits (workspace_id, id)
    DEFERRABLE INITIALLY DEFERRED,
  FOREIGN KEY (workspace_id, parent_operation_id) REFERENCES operations (workspace_id, operation_id)
    DEFERRABLE INITIALLY DEFERRED,
  CHECK ((outcome = 'ACCEPTED') = (commit_id IS NOT NULL))
);
CREATE UNIQUE INDEX operations_idempotency
  ON operations (workspace_id, actor_id, idempotency_key) WHERE idempotency_key IS NOT NULL;

CREATE TABLE outbox (
  workspace_id uuid NOT NULL,
  event_id uuid NOT NULL,
  commit_id uuid NOT NULL,
  commit_sequence bigint NOT NULL,
  operation_ids uuid[] NOT NULL,
  effect text NOT NULL,
  payload jsonb NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (workspace_id, event_id),
  FOREIGN KEY (workspace_id, commit_id) REFERENCES commits (workspace_id, id)
);

-- Record tables. Immutable kinds are one row per ID. Revisioned kinds keep every revision in
-- <plural> and the current pointer in <singular>_heads; cross-kind identity FKs point at heads.
-- Metadata columns on every record row: workspace_id, id, [revision], created_by,
-- created_operation_id, created_at.

CREATE TABLE source_heads (workspace_id uuid NOT NULL, id uuid NOT NULL, revision integer NOT NULL,
  PRIMARY KEY (workspace_id, id));
CREATE TABLE claim_heads (workspace_id uuid NOT NULL, id uuid NOT NULL, revision integer NOT NULL,
  PRIMARY KEY (workspace_id, id));
CREATE TABLE evidence_relationship_heads (workspace_id uuid NOT NULL, id uuid NOT NULL,
  revision integer NOT NULL, PRIMARY KEY (workspace_id, id));
CREATE TABLE finding_heads (workspace_id uuid NOT NULL, id uuid NOT NULL, revision integer NOT NULL,
  PRIMARY KEY (workspace_id, id));
CREATE TABLE decision_heads (workspace_id uuid NOT NULL, id uuid NOT NULL, revision integer NOT NULL,
  PRIMARY KEY (workspace_id, id));
CREATE TABLE job_heads (workspace_id uuid NOT NULL, id uuid NOT NULL, revision integer NOT NULL,
  PRIMARY KEY (workspace_id, id));
CREATE TABLE proposal_heads (workspace_id uuid NOT NULL, id uuid NOT NULL, revision integer NOT NULL,
  PRIMARY KEY (workspace_id, id));
CREATE TABLE auto_policy_heads (workspace_id uuid NOT NULL, id uuid NOT NULL,
  revision integer NOT NULL, PRIMARY KEY (workspace_id, id));
CREATE TABLE board_heads (workspace_id uuid NOT NULL, id uuid NOT NULL, revision integer NOT NULL,
  PRIMARY KEY (workspace_id, id));
CREATE TABLE frame_heads (workspace_id uuid NOT NULL, id uuid NOT NULL, revision integer NOT NULL,
  PRIMARY KEY (workspace_id, id));
CREATE TABLE stroke_heads (workspace_id uuid NOT NULL, id uuid NOT NULL, revision integer NOT NULL,
  PRIMARY KEY (workspace_id, id));
CREATE TABLE card_heads (workspace_id uuid NOT NULL, id uuid NOT NULL, revision integer NOT NULL,
  PRIMARY KEY (workspace_id, id));

CREATE TABLE source_snapshots (
  workspace_id uuid NOT NULL,
  id uuid NOT NULL,
  source_id uuid NOT NULL,
  retrieved_at text NOT NULL,
  content_hash text NOT NULL,
  parser_version text NOT NULL,
  rights text NOT NULL,
  retention_notes text,
  media_type text NOT NULL,
  text text NOT NULL,
  created_by jsonb NOT NULL,
  created_operation_id uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (workspace_id, id),
  FOREIGN KEY (workspace_id, source_id) REFERENCES source_heads (workspace_id, id)
    DEFERRABLE INITIALLY DEFERRED
);

CREATE TABLE sources (
  workspace_id uuid NOT NULL,
  id uuid NOT NULL,
  revision integer NOT NULL CHECK (revision >= 1),
  locator jsonb NOT NULL,
  identifiers jsonb NOT NULL,
  rights text NOT NULL,
  retention_notes text,
  latest_snapshot_id uuid NOT NULL,
  created_by jsonb NOT NULL,
  created_operation_id uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (workspace_id, id, revision),
  FOREIGN KEY (workspace_id, latest_snapshot_id) REFERENCES source_snapshots (workspace_id, id)
    DEFERRABLE INITIALLY DEFERRED
);

CREATE TABLE excerpts (
  workspace_id uuid NOT NULL,
  id uuid NOT NULL,
  snapshot_id uuid NOT NULL,
  exact_quote text NOT NULL,
  prefix text,
  suffix text,
  page integer,
  region jsonb,
  start_offset integer,
  end_offset integer,
  anchor_state text NOT NULL CHECK (anchor_state IN ('resolved', 'unresolved')),
  created_by jsonb NOT NULL,
  created_operation_id uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (workspace_id, id),
  FOREIGN KEY (workspace_id, snapshot_id) REFERENCES source_snapshots (workspace_id, id)
    DEFERRABLE INITIALLY DEFERRED,
  CHECK ((anchor_state = 'resolved') = (start_offset IS NOT NULL AND end_offset IS NOT NULL))
);

CREATE TABLE claim_revisions (
  workspace_id uuid NOT NULL,
  id uuid NOT NULL,
  claim_id uuid NOT NULL,
  revision integer NOT NULL CHECK (revision >= 1),
  text text NOT NULL,
  scope text NOT NULL,
  author uuid NOT NULL,
  supersedes_revision integer,
  created_by jsonb NOT NULL,
  created_operation_id uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (workspace_id, id),
  UNIQUE (workspace_id, claim_id, revision),
  FOREIGN KEY (workspace_id, claim_id) REFERENCES claim_heads (workspace_id, id)
    DEFERRABLE INITIALLY DEFERRED
);

CREATE TABLE claims (
  workspace_id uuid NOT NULL,
  id uuid NOT NULL,
  revision integer NOT NULL CHECK (revision >= 1),
  current_revision integer NOT NULL,
  created_by jsonb NOT NULL,
  created_operation_id uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (workspace_id, id, revision),
  FOREIGN KEY (workspace_id, id, current_revision)
    REFERENCES claim_revisions (workspace_id, claim_id, revision) DEFERRABLE INITIALLY DEFERRED
);

CREATE TABLE evidence_relationships (
  workspace_id uuid NOT NULL,
  id uuid NOT NULL,
  revision integer NOT NULL CHECK (revision >= 1),
  -- Phase 0 resolves only Excerpt evidence; TableCell/ResultReference are reserved (INV-4).
  evidence_kind text NOT NULL CHECK (evidence_kind = 'Excerpt'),
  evidence_id uuid NOT NULL,
  claim_id uuid NOT NULL,
  claim_revision integer NOT NULL,
  type text NOT NULL CHECK (type IN ('supports', 'challenges', 'qualifies', 'contextualizes')),
  scope text,
  explanation text NOT NULL,
  extraction_method jsonb NOT NULL,
  review_status text NOT NULL
    CHECK (review_status IN ('unreviewed', 'reviewed', 'rejected', 'changes_requested')),
  -- System-written by ReviseClaim; never a review state (INV-18, INV-27).
  assessment_state text NOT NULL CHECK (assessment_state IN ('current', 'needs_reassessment')),
  review_ids uuid[] NOT NULL,
  created_by jsonb NOT NULL,
  created_operation_id uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (workspace_id, id, revision),
  FOREIGN KEY (workspace_id, evidence_id) REFERENCES excerpts (workspace_id, id)
    DEFERRABLE INITIALLY DEFERRED,
  FOREIGN KEY (workspace_id, claim_id, claim_revision)
    REFERENCES claim_revisions (workspace_id, claim_id, revision) DEFERRABLE INITIALLY DEFERRED
);
CREATE INDEX evidence_relationships_by_claim
  ON evidence_relationships (workspace_id, claim_id, claim_revision);

CREATE TABLE findings (
  workspace_id uuid NOT NULL,
  id uuid NOT NULL,
  revision integer NOT NULL CHECK (revision >= 1),
  statement text NOT NULL,
  scope text NOT NULL,
  evidence_relationship_refs jsonb NOT NULL,
  assumptions jsonb NOT NULL,
  limitations jsonb NOT NULL,
  owner_id uuid NOT NULL,
  review_status text NOT NULL
    CHECK (review_status IN ('unreviewed', 'reviewed', 'rejected', 'changes_requested')),
  review_ids uuid[] NOT NULL,
  created_by jsonb NOT NULL,
  created_operation_id uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (workspace_id, id, revision)
);

CREATE TABLE decisions (
  workspace_id uuid NOT NULL,
  id uuid NOT NULL,
  revision integer NOT NULL CHECK (revision >= 1),
  question text NOT NULL,
  options jsonb NOT NULL,
  criteria jsonb NOT NULL,
  evidence_refs jsonb NOT NULL,
  assumptions jsonb NOT NULL,
  owner_id uuid NOT NULL,
  chosen_option text,
  pinned_versions jsonb NOT NULL,
  revisit_conditions jsonb NOT NULL,
  review_status text NOT NULL
    CHECK (review_status IN ('unreviewed', 'reviewed', 'rejected', 'changes_requested')),
  review_ids uuid[] NOT NULL,
  created_by jsonb NOT NULL,
  created_operation_id uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (workspace_id, id, revision)
);

CREATE TABLE jobs (
  workspace_id uuid NOT NULL,
  id uuid NOT NULL,
  revision integer NOT NULL CHECK (revision >= 1),
  question text NOT NULL,
  scope jsonb NOT NULL,
  budget jsonb NOT NULL,
  deadline timestamptz,
  subquestions jsonb NOT NULL,
  stopping_rule text NOT NULL,
  context_policy text NOT NULL
    CHECK (context_policy IN ('snapshot', 'refresh_selected', 'refresh_all')),
  status text NOT NULL,
  grant_ jsonb,
  lease jsonb,
  created_by jsonb NOT NULL,
  created_operation_id uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (workspace_id, id, revision)
);

CREATE TABLE proposals (
  workspace_id uuid NOT NULL,
  id uuid NOT NULL,
  revision integer NOT NULL CHECK (revision >= 1),
  generated_by jsonb NOT NULL,
  -- No FK: jobs have no create operation in Phase 0; the job is checked at apply time.
  job_id uuid,
  operations jsonb NOT NULL,
  dependencies jsonb NOT NULL,
  relied_targets jsonb NOT NULL,
  patch_revision integer NOT NULL,
  patch_digest text NOT NULL,
  supersedes_proposal_id uuid,
  state text NOT NULL CHECK (state IN ('SUBMITTED', 'BLOCKED', 'NEEDS_REVIEW', 'APPROVED',
                                       'PARTIALLY_APPLIED', 'APPLIED', 'REJECTED', 'SUPERSEDED')),
  reason_codes text[] NOT NULL,
  validation_report jsonb NOT NULL,
  applied_operation_ids uuid[] NOT NULL,
  reject_reason text,
  created_by jsonb NOT NULL,
  created_operation_id uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (workspace_id, id, revision),
  FOREIGN KEY (workspace_id, supersedes_proposal_id) REFERENCES proposal_heads (workspace_id, id)
    DEFERRABLE INITIALLY DEFERRED
);

CREATE TABLE approvals (
  workspace_id uuid NOT NULL,
  id uuid NOT NULL,
  proposal_id uuid NOT NULL,
  patch_revision integer NOT NULL,
  patch_digest text NOT NULL,
  selected_operation_ids uuid[] NOT NULL,
  target_revisions jsonb NOT NULL,
  authorized_by uuid NOT NULL,
  authorized_at timestamptz NOT NULL,
  created_by jsonb NOT NULL,
  created_operation_id uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (workspace_id, id),
  FOREIGN KEY (workspace_id, proposal_id) REFERENCES proposal_heads (workspace_id, id)
    DEFERRABLE INITIALLY DEFERRED
);

CREATE TABLE auto_policies (
  workspace_id uuid NOT NULL,
  id uuid NOT NULL,
  revision integer NOT NULL CHECK (revision >= 1),
  granted_by uuid NOT NULL,
  scope jsonb NOT NULL,
  allowed_operations text[] NOT NULL,
  protected text[] NOT NULL,
  limits jsonb NOT NULL,
  expires_at timestamptz,
  revoked_at timestamptz,
  created_by jsonb NOT NULL,
  created_operation_id uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (workspace_id, id, revision)
);

CREATE TABLE reviews (
  workspace_id uuid NOT NULL,
  id uuid NOT NULL,
  target_kind text NOT NULL CHECK (target_kind IN ('EvidenceRelationship', 'Finding', 'Decision')),
  target_relationship_id uuid,
  target_finding_id uuid,
  target_decision_id uuid,
  target_revision integer NOT NULL,
  reviewer_id uuid NOT NULL,
  reviewed_at timestamptz NOT NULL,
  judgment text NOT NULL CHECK (judgment IN ('reviewed', 'rejected', 'changes_requested')),
  comment text,
  created_by jsonb NOT NULL,
  created_operation_id uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (workspace_id, id),
  CHECK (num_nonnulls(target_relationship_id, target_finding_id, target_decision_id) = 1),
  CHECK ((target_kind = 'EvidenceRelationship') = (target_relationship_id IS NOT NULL)),
  CHECK ((target_kind = 'Finding') = (target_finding_id IS NOT NULL)),
  CHECK ((target_kind = 'Decision') = (target_decision_id IS NOT NULL)),
  -- A review binds one exact reviewed revision (INV-27).
  FOREIGN KEY (workspace_id, target_relationship_id, target_revision)
    REFERENCES evidence_relationships (workspace_id, id, revision) DEFERRABLE INITIALLY DEFERRED,
  FOREIGN KEY (workspace_id, target_finding_id, target_revision)
    REFERENCES findings (workspace_id, id, revision) DEFERRABLE INITIALLY DEFERRED,
  FOREIGN KEY (workspace_id, target_decision_id, target_revision)
    REFERENCES decisions (workspace_id, id, revision) DEFERRABLE INITIALLY DEFERRED
);

CREATE TABLE boards (
  workspace_id uuid NOT NULL,
  id uuid NOT NULL,
  revision integer NOT NULL CHECK (revision >= 1),
  title text NOT NULL,
  owner_id uuid NOT NULL,
  default_mode text NOT NULL CHECK (default_mode = 'Manual'),
  created_by jsonb NOT NULL,
  created_operation_id uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (workspace_id, id, revision)
);

CREATE TABLE frames (
  workspace_id uuid NOT NULL,
  id uuid NOT NULL,
  revision integer NOT NULL CHECK (revision >= 1),
  board_id uuid NOT NULL,
  title text NOT NULL,
  bounds jsonb NOT NULL,
  mode text NOT NULL CHECK (mode IN ('Manual', 'Auto')),
  locked boolean NOT NULL,
  auto_policy_ref jsonb,
  created_by jsonb NOT NULL,
  created_operation_id uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (workspace_id, id, revision),
  FOREIGN KEY (workspace_id, board_id) REFERENCES board_heads (workspace_id, id)
    DEFERRABLE INITIALLY DEFERRED
);

CREATE TABLE strokes (
  workspace_id uuid NOT NULL,
  id uuid NOT NULL,
  revision integer NOT NULL CHECK (revision >= 1),
  board_id uuid NOT NULL,
  frame_id uuid,
  pointer_type text NOT NULL CHECK (pointer_type IN ('pen', 'touch', 'mouse')),
  coordinate_space text NOT NULL,
  chunk_refs uuid[] NOT NULL,
  end_state text NOT NULL CHECK (end_state IN ('open', 'completed', 'interrupted', 'abandoned')),
  -- Q6: derived from raw points at sealing; null while open.
  pressure_reported boolean,
  CHECK ((end_state = 'open') = (pressure_reported IS NULL)),
  created_by jsonb NOT NULL,
  created_operation_id uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (workspace_id, id, revision),
  FOREIGN KEY (workspace_id, board_id) REFERENCES board_heads (workspace_id, id)
    DEFERRABLE INITIALLY DEFERRED,
  FOREIGN KEY (workspace_id, frame_id) REFERENCES frame_heads (workspace_id, id)
    DEFERRABLE INITIALLY DEFERRED
);

-- Original ink (INV-2): chunk content is immutable; only the stroke head moves.
CREATE TABLE stroke_chunks (
  workspace_id uuid NOT NULL,
  stroke_id uuid NOT NULL,
  idx integer NOT NULL CHECK (idx >= 0),
  id uuid NOT NULL,
  -- json, not jsonb: the stored text is exactly the serialized raw points (Q6).
  points json NOT NULL,
  digest text NOT NULL,
  created_operation_id uuid NOT NULL,
  PRIMARY KEY (workspace_id, stroke_id, idx),
  UNIQUE (workspace_id, id),
  FOREIGN KEY (workspace_id, stroke_id) REFERENCES stroke_heads (workspace_id, id)
    DEFERRABLE INITIALLY DEFERRED,
  FOREIGN KEY (workspace_id, created_operation_id) REFERENCES operations (workspace_id, operation_id)
    DEFERRABLE INITIALLY DEFERRED
);

-- A card is a view: exactly one canonical target column is set (INV-21, WB-10). A pinned
-- revision of a revisioned target must exist as that exact revision.
CREATE TABLE cards (
  workspace_id uuid NOT NULL,
  id uuid NOT NULL,
  revision integer NOT NULL CHECK (revision >= 1),
  board_id uuid NOT NULL,
  frame_id uuid,
  view_kind text NOT NULL CHECK (view_kind IN ('Source', 'SourceSnapshot', 'Excerpt', 'Claim',
                                               'EvidenceRelationship', 'Finding', 'Decision')),
  view_mode text NOT NULL CHECK (view_mode IN ('follow', 'pinned')),
  view_revision integer,
  view_source_id uuid,
  view_snapshot_id uuid,
  view_excerpt_id uuid,
  view_claim_id uuid,
  view_relationship_id uuid,
  view_finding_id uuid,
  view_decision_id uuid,
  position jsonb NOT NULL,
  size jsonb NOT NULL,
  locked boolean NOT NULL,
  created_by jsonb NOT NULL,
  created_operation_id uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (workspace_id, id, revision),
  CHECK (num_nonnulls(view_source_id, view_snapshot_id, view_excerpt_id, view_claim_id,
                      view_relationship_id, view_finding_id, view_decision_id) = 1),
  CHECK ((view_kind = 'Source') = (view_source_id IS NOT NULL)),
  CHECK ((view_kind = 'SourceSnapshot') = (view_snapshot_id IS NOT NULL)),
  CHECK ((view_kind = 'Excerpt') = (view_excerpt_id IS NOT NULL)),
  CHECK ((view_kind = 'Claim') = (view_claim_id IS NOT NULL)),
  CHECK ((view_kind = 'EvidenceRelationship') = (view_relationship_id IS NOT NULL)),
  CHECK ((view_kind = 'Finding') = (view_finding_id IS NOT NULL)),
  CHECK ((view_kind = 'Decision') = (view_decision_id IS NOT NULL)),
  CHECK ((view_mode = 'pinned' AND view_kind NOT IN ('SourceSnapshot', 'Excerpt'))
         = (view_revision IS NOT NULL)),
  FOREIGN KEY (workspace_id, board_id) REFERENCES board_heads (workspace_id, id)
    DEFERRABLE INITIALLY DEFERRED,
  FOREIGN KEY (workspace_id, frame_id) REFERENCES frame_heads (workspace_id, id)
    DEFERRABLE INITIALLY DEFERRED,
  FOREIGN KEY (workspace_id, view_source_id) REFERENCES source_heads (workspace_id, id)
    DEFERRABLE INITIALLY DEFERRED,
  FOREIGN KEY (workspace_id, view_source_id, view_revision)
    REFERENCES sources (workspace_id, id, revision) DEFERRABLE INITIALLY DEFERRED,
  FOREIGN KEY (workspace_id, view_snapshot_id) REFERENCES source_snapshots (workspace_id, id)
    DEFERRABLE INITIALLY DEFERRED,
  FOREIGN KEY (workspace_id, view_excerpt_id) REFERENCES excerpts (workspace_id, id)
    DEFERRABLE INITIALLY DEFERRED,
  FOREIGN KEY (workspace_id, view_claim_id) REFERENCES claim_heads (workspace_id, id)
    DEFERRABLE INITIALLY DEFERRED,
  FOREIGN KEY (workspace_id, view_claim_id, view_revision)
    REFERENCES claims (workspace_id, id, revision) DEFERRABLE INITIALLY DEFERRED,
  FOREIGN KEY (workspace_id, view_relationship_id)
    REFERENCES evidence_relationship_heads (workspace_id, id) DEFERRABLE INITIALLY DEFERRED,
  FOREIGN KEY (workspace_id, view_relationship_id, view_revision)
    REFERENCES evidence_relationships (workspace_id, id, revision) DEFERRABLE INITIALLY DEFERRED,
  FOREIGN KEY (workspace_id, view_finding_id) REFERENCES finding_heads (workspace_id, id)
    DEFERRABLE INITIALLY DEFERRED,
  FOREIGN KEY (workspace_id, view_finding_id, view_revision)
    REFERENCES findings (workspace_id, id, revision) DEFERRABLE INITIALLY DEFERRED,
  FOREIGN KEY (workspace_id, view_decision_id) REFERENCES decision_heads (workspace_id, id)
    DEFERRABLE INITIALLY DEFERRED,
  FOREIGN KEY (workspace_id, view_decision_id, view_revision)
    REFERENCES decisions (workspace_id, id, revision) DEFERRABLE INITIALLY DEFERRED
);

-- Shared constraints for every record table and head table.
DO $$
DECLARE
  rec record;
BEGIN
  FOR rec IN SELECT * FROM (VALUES
      ('source_heads', 'sources'), ('claim_heads', 'claims'),
      ('evidence_relationship_heads', 'evidence_relationships'), ('finding_heads', 'findings'),
      ('decision_heads', 'decisions'), ('job_heads', 'jobs'), ('proposal_heads', 'proposals'),
      ('auto_policy_heads', 'auto_policies'), ('board_heads', 'boards'),
      ('frame_heads', 'frames'), ('stroke_heads', 'strokes'), ('card_heads', 'cards'))
    AS t (heads, revisions)
  LOOP
    EXECUTE format(
      'ALTER TABLE %I ADD FOREIGN KEY (workspace_id, id, revision) REFERENCES %I (workspace_id, id, revision) DEFERRABLE INITIALLY DEFERRED',
      rec.heads, rec.revisions);
  END LOOP;

  FOR rec IN SELECT unnest(ARRAY['source_snapshots', 'sources', 'excerpts', 'claim_revisions',
      'claims', 'evidence_relationships', 'findings', 'decisions', 'jobs', 'proposals',
      'approvals', 'auto_policies', 'reviews', 'boards', 'frames', 'strokes', 'cards']) AS name
  LOOP
    EXECUTE format(
      'ALTER TABLE %I ADD FOREIGN KEY (workspace_id, created_operation_id) REFERENCES operations (workspace_id, operation_id) DEFERRABLE INITIALLY DEFERRED',
      rec.name);
  END LOOP;
END $$;

CREATE FUNCTION deny_mutation() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  RAISE EXCEPTION '% on % is not allowed: table is append-only', TG_OP, TG_TABLE_NAME
    USING ERRCODE = 'integrity_constraint_violation';
END $$;

CREATE FUNCTION heads_advance_by_one() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  IF NEW.id <> OLD.id OR NEW.workspace_id <> OLD.workspace_id
     OR NEW.revision <> OLD.revision + 1 THEN
    RAISE EXCEPTION 'head for % % may only advance by one revision', TG_TABLE_NAME, OLD.id
      USING ERRCODE = 'integrity_constraint_violation';
  END IF;
  RETURN NEW;
END $$;

-- Immutable tables refuse UPDATE/DELETE per row and TRUNCATE per statement, even for the
-- owner (defense in depth behind the runtime grants). Heads refuse DELETE/TRUNCATE and may
-- only advance by one revision.
DO $$
DECLARE
  name text;
BEGIN
  FOREACH name IN ARRAY ARRAY['commits', 'operations', 'outbox', 'stroke_chunks',
      'source_snapshots', 'sources', 'excerpts', 'claim_revisions', 'claims',
      'evidence_relationships', 'findings', 'decisions', 'jobs', 'proposals', 'approvals',
      'auto_policies', 'reviews', 'boards', 'frames', 'strokes', 'cards']
  LOOP
    EXECUTE format('CREATE TRIGGER %I BEFORE UPDATE OR DELETE ON %I FOR EACH ROW EXECUTE FUNCTION deny_mutation()',
      name || '_immutable', name);
    EXECUTE format('CREATE TRIGGER %I BEFORE TRUNCATE ON %I FOR EACH STATEMENT EXECUTE FUNCTION deny_mutation()',
      name || '_no_truncate', name);
    EXECUTE format('GRANT SELECT, INSERT ON %I TO cboard_runtime', name);
  END LOOP;

  FOREACH name IN ARRAY ARRAY['source_heads', 'claim_heads', 'evidence_relationship_heads',
      'finding_heads', 'decision_heads', 'job_heads', 'proposal_heads', 'auto_policy_heads',
      'board_heads', 'frame_heads', 'stroke_heads', 'card_heads']
  LOOP
    EXECUTE format('CREATE TRIGGER %I BEFORE DELETE ON %I FOR EACH ROW EXECUTE FUNCTION deny_mutation()',
      name || '_no_delete', name);
    EXECUTE format('CREATE TRIGGER %I BEFORE TRUNCATE ON %I FOR EACH STATEMENT EXECUTE FUNCTION deny_mutation()',
      name || '_no_truncate', name);
    EXECUTE format('CREATE TRIGGER %I BEFORE UPDATE ON %I FOR EACH ROW EXECUTE FUNCTION heads_advance_by_one()',
      name || '_advance', name);
    EXECUTE format('GRANT SELECT, INSERT, UPDATE ON %I TO cboard_runtime', name);
  END LOOP;
END $$;

-- Commit sequences only move forward by one and are never removed.
CREATE FUNCTION sequence_advance_by_one() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  IF NEW.workspace_id <> OLD.workspace_id OR NEW.last_sequence <> OLD.last_sequence + 1 THEN
    RAISE EXCEPTION 'sequence for % may only advance by one', OLD.workspace_id
      USING ERRCODE = 'integrity_constraint_violation';
  END IF;
  RETURN NEW;
END $$;
CREATE TRIGGER workspace_sequences_advance BEFORE UPDATE ON workspace_sequences
  FOR EACH ROW EXECUTE FUNCTION sequence_advance_by_one();
CREATE TRIGGER workspace_sequences_no_delete BEFORE DELETE ON workspace_sequences
  FOR EACH ROW EXECUTE FUNCTION deny_mutation();
CREATE TRIGGER workspace_sequences_no_truncate BEFORE TRUNCATE ON workspace_sequences
  FOR EACH STATEMENT EXECUTE FUNCTION deny_mutation();

GRANT SELECT ON workspace_members TO cboard_runtime;
GRANT SELECT, INSERT, UPDATE ON workspace_sequences TO cboard_runtime;

-- Least privilege: the runtime role never truncates, deletes or creates objects.
REVOKE TRUNCATE, DELETE, REFERENCES, TRIGGER ON ALL TABLES IN SCHEMA public FROM cboard_runtime;
REVOKE CREATE ON SCHEMA public FROM PUBLIC;
ALTER DEFAULT PRIVILEGES IN SCHEMA public REVOKE ALL ON TABLES FROM cboard_runtime;
