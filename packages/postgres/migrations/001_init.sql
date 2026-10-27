-- Phase 0 schema. Generic append-only revision store plus mutable head pointers (D4).
-- Runtime role may INSERT/SELECT everywhere and UPDATE only heads and sequences (INV-1, EV-03).

DO $$ BEGIN
  IF NOT EXISTS (SELECT FROM pg_roles WHERE rolname = 'cboard_runtime') THEN
    CREATE ROLE cboard_runtime NOLOGIN;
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
  id uuid PRIMARY KEY,
  workspace_id uuid NOT NULL,
  sequence bigint NOT NULL,
  operation_ids uuid[] NOT NULL,
  actor jsonb NOT NULL,
  on_behalf_of uuid NOT NULL,
  job_id uuid,
  authority_ref jsonb,
  effect text NOT NULL CHECK (effect IN ('active_graph', 'governance', 'presentation')),
  created_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE (workspace_id, sequence)
);

CREATE TABLE operations (
  operation_id uuid PRIMARY KEY,
  workspace_id uuid NOT NULL,
  actor_id uuid NOT NULL,
  idempotency_key text,
  request_digest text,
  name text NOT NULL,
  outcome text NOT NULL CHECK (outcome IN ('ACCEPTED', 'REJECTED', 'CONFLICTED')),
  receipt jsonb NOT NULL,
  commit_id uuid REFERENCES commits (id) DEFERRABLE INITIALLY DEFERRED,
  parent_operation_id uuid,
  envelope jsonb NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  CHECK ((outcome = 'ACCEPTED') = (commit_id IS NOT NULL))
);
CREATE UNIQUE INDEX operations_idempotency
  ON operations (workspace_id, actor_id, idempotency_key) WHERE idempotency_key IS NOT NULL;

CREATE TABLE record_revisions (
  workspace_id uuid NOT NULL,
  kind text NOT NULL,
  id uuid NOT NULL,
  revision integer NOT NULL CHECK (revision >= 1),
  content jsonb NOT NULL,
  created_by jsonb NOT NULL,
  created_operation_id uuid NOT NULL REFERENCES operations (operation_id) DEFERRABLE INITIALLY DEFERRED,
  created_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (kind, id, revision)
);
CREATE INDEX relationships_by_claim ON record_revisions ((content -> 'claim_ref' ->> 'id'))
  WHERE kind = 'EvidenceRelationship';

CREATE TABLE record_heads (
  workspace_id uuid NOT NULL,
  kind text NOT NULL,
  id uuid NOT NULL,
  revision integer NOT NULL,
  PRIMARY KEY (kind, id),
  FOREIGN KEY (kind, id, revision) REFERENCES record_revisions (kind, id, revision)
    DEFERRABLE INITIALLY DEFERRED
);

CREATE TABLE stroke_chunks (
  workspace_id uuid NOT NULL,
  stroke_id uuid NOT NULL,
  idx integer NOT NULL CHECK (idx >= 0),
  id uuid NOT NULL UNIQUE,
  points jsonb NOT NULL,
  digest text NOT NULL,
  created_operation_id uuid NOT NULL,
  PRIMARY KEY (stroke_id, idx)
);

CREATE TABLE outbox (
  event_id uuid PRIMARY KEY,
  workspace_id uuid NOT NULL,
  commit_id uuid NOT NULL,
  commit_sequence bigint NOT NULL,
  operation_ids uuid[] NOT NULL,
  effect text NOT NULL,
  payload jsonb NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now()
);

CREATE FUNCTION deny_mutation() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  RAISE EXCEPTION '% on % is not allowed: table is append-only', TG_OP, TG_TABLE_NAME
    USING ERRCODE = 'integrity_constraint_violation';
END $$;

CREATE TRIGGER record_revisions_immutable BEFORE UPDATE OR DELETE ON record_revisions
  FOR EACH ROW EXECUTE FUNCTION deny_mutation();
CREATE TRIGGER commits_immutable BEFORE UPDATE OR DELETE ON commits
  FOR EACH ROW EXECUTE FUNCTION deny_mutation();
CREATE TRIGGER operations_immutable BEFORE UPDATE OR DELETE ON operations
  FOR EACH ROW EXECUTE FUNCTION deny_mutation();
CREATE TRIGGER stroke_chunks_immutable BEFORE UPDATE OR DELETE ON stroke_chunks
  FOR EACH ROW EXECUTE FUNCTION deny_mutation();
CREATE TRIGGER outbox_immutable BEFORE UPDATE OR DELETE ON outbox
  FOR EACH ROW EXECUTE FUNCTION deny_mutation();
CREATE TRIGGER heads_no_delete BEFORE DELETE ON record_heads
  FOR EACH ROW EXECUTE FUNCTION deny_mutation();

CREATE FUNCTION heads_advance_by_one() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  IF NEW.kind <> OLD.kind OR NEW.id <> OLD.id OR NEW.workspace_id <> OLD.workspace_id
     OR NEW.revision <> OLD.revision + 1 THEN
    RAISE EXCEPTION 'head for % % may only advance by one revision', OLD.kind, OLD.id
      USING ERRCODE = 'integrity_constraint_violation';
  END IF;
  RETURN NEW;
END $$;
CREATE TRIGGER heads_advance BEFORE UPDATE ON record_heads
  FOR EACH ROW EXECUTE FUNCTION heads_advance_by_one();

GRANT SELECT ON workspace_members TO cboard_runtime;
GRANT SELECT, INSERT ON commits, operations, record_revisions, stroke_chunks, outbox
  TO cboard_runtime;
GRANT SELECT, INSERT, UPDATE ON record_heads, workspace_sequences TO cboard_runtime;
