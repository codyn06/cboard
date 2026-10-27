-- Review-state guard (INV-18, INV-9, T14): review_status on a revision of an evidence
-- relationship, finding or decision changes only through an accepted human RecordReview.
--
-- Revision tables are insert-only (001 deny_mutation), so a status change is the INSERT of
-- revision N whose review_status differs from revision N-1. A deferred constraint trigger
-- checks it at commit, after savepoint rollbacks are resolved and regardless of the order in
-- which the operation service writes revisions, reviews, operations and commits. It never
-- compares xmin or transaction ids. assessment_state (INV-27, T6) is not inspected: a
-- revision that keeps review_status passes untouched.
--
-- Limitation: this is consistency enforcement, not independent authentication. The runtime
-- role can INSERT into operations, commits and reviews, so SQL access with runtime
-- credentials can still forge a mutually consistent audit trail (operation, commit, review
-- and revision) that this guard accepts. It is defense in depth behind the operation
-- service, which remains the only legitimate writer.
--
-- Violations raise SQLSTATE 23000 (integrity_constraint_violation).

CREATE FUNCTION review_status_guard() RETURNS trigger
  LANGUAGE plpgsql
  SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
  target_kind text;
  target_column text;
  previous_status text;
  op record;
  review_id uuid;
  reviewer_id uuid;
  review_count integer;
  sibling_count integer;
BEGIN
  CASE TG_TABLE_NAME
    WHEN 'evidence_relationships' THEN
      target_kind := 'EvidenceRelationship';
      target_column := 'target_relationship_id';
    WHEN 'findings' THEN
      target_kind := 'Finding';
      target_column := 'target_finding_id';
    WHEN 'decisions' THEN
      target_kind := 'Decision';
      target_column := 'target_decision_id';
    ELSE
      RAISE EXCEPTION 'review_status_guard is not defined for %', TG_TABLE_NAME
        USING ERRCODE = 'integrity_constraint_violation';
  END CASE;

  IF NEW.revision = 1 THEN
    IF NEW.review_status <> 'unreviewed' THEN
      RAISE EXCEPTION '% % revision 1 must be unreviewed, got % (INV-18)',
        target_kind, NEW.id, NEW.review_status
        USING ERRCODE = 'integrity_constraint_violation';
    END IF;
    RETURN NULL;
  END IF;

  EXECUTE format(
    'SELECT review_status FROM public.%I WHERE workspace_id = $1 AND id = $2 AND revision = $3',
    TG_TABLE_NAME)
    INTO previous_status
    USING NEW.workspace_id, NEW.id, NEW.revision - 1;
  IF previous_status IS NULL THEN
    RAISE EXCEPTION '% % revision % has no revision %',
      target_kind, NEW.id, NEW.revision, NEW.revision - 1
      USING ERRCODE = 'integrity_constraint_violation';
  END IF;
  IF previous_status = NEW.review_status THEN
    RETURN NULL;
  END IF;

  -- The creating operation: an accepted RecordReview in this workspace whose envelope actor,
  -- operations.actor_id and commit actor are the same human. Envelope and commit shapes are
  -- the ones the operation service writes (OperationEnvelope.actor, commits.actor Principal).
  SELECT o.actor_id, o.envelope, c.actor AS commit_actor, c.operation_ids
    INTO op
    FROM public.operations o
    JOIN public.commits c ON c.workspace_id = o.workspace_id AND c.id = o.commit_id
   WHERE o.workspace_id = NEW.workspace_id
     AND o.operation_id = NEW.created_operation_id
     AND o.name = 'RecordReview'
     AND o.outcome = 'ACCEPTED';
  IF NOT FOUND THEN
    RAISE EXCEPTION '% % review_status % -> % needs an accepted RecordReview operation in this workspace (INV-18)',
      target_kind, NEW.id, previous_status, NEW.review_status
      USING ERRCODE = 'integrity_constraint_violation';
  END IF;
  IF op.envelope ->> 'name' IS DISTINCT FROM 'RecordReview'
     OR op.envelope ->> 'operation_id' IS DISTINCT FROM NEW.created_operation_id::text
     OR op.envelope ->> 'workspace_id' IS DISTINCT FROM NEW.workspace_id::text
     OR op.envelope -> 'actor' ->> 'kind' IS DISTINCT FROM 'human'
     OR op.envelope -> 'actor' ->> 'id' IS DISTINCT FROM op.actor_id::text
     OR op.commit_actor ->> 'kind' IS DISTINCT FROM 'human'
     OR op.commit_actor ->> 'id' IS DISTINCT FROM op.actor_id::text
     OR (NEW.created_operation_id = ANY (op.operation_ids)) IS NOT TRUE THEN
    RAISE EXCEPTION '% % review_status change is not attributed to one human actor across envelope, operation and commit (INV-18, T14)',
      target_kind, NEW.id
      USING ERRCODE = 'integrity_constraint_violation';
  END IF;

  -- Exactly one Review from that operation, binding revision N-1 with the new judgment.
  SELECT count(*) INTO review_count
    FROM public.reviews r
   WHERE r.workspace_id = NEW.workspace_id AND r.created_operation_id = NEW.created_operation_id;
  IF review_count <> 1 THEN
    RAISE EXCEPTION '% % review_status change needs exactly one Review from operation %, found %',
      target_kind, NEW.id, NEW.created_operation_id, review_count
      USING ERRCODE = 'integrity_constraint_violation';
  END IF;
  EXECUTE format(
    'SELECT r.id, r.reviewer_id FROM public.reviews r
      WHERE r.workspace_id = $1 AND r.created_operation_id = $2 AND r.target_kind = $3
        AND r.%I = $4 AND r.target_revision = $5 AND r.judgment = $6',
    target_column)
    INTO review_id, reviewer_id
    USING NEW.workspace_id, NEW.created_operation_id, target_kind, NEW.id, NEW.revision - 1,
      NEW.review_status;
  IF review_id IS NULL THEN
    RAISE EXCEPTION '% % review_status % needs a Review of revision % with that judgment (INV-27)',
      target_kind, NEW.id, NEW.review_status, NEW.revision - 1
      USING ERRCODE = 'integrity_constraint_violation';
  END IF;
  IF reviewer_id IS DISTINCT FROM op.actor_id THEN
    RAISE EXCEPTION '% % Review reviewer is not the RecordReview actor (INV-18)', target_kind, NEW.id
      USING ERRCODE = 'integrity_constraint_violation';
  END IF;
  IF (review_id = ANY (NEW.review_ids)) IS NOT TRUE THEN
    RAISE EXCEPTION '% % revision % review_ids omit Review %',
      target_kind, NEW.id, NEW.revision, review_id
      USING ERRCODE = 'integrity_constraint_violation';
  END IF;

  -- One RecordReview revises its target once: a reused operation cannot move it again.
  EXECUTE format(
    'SELECT count(*) FROM public.%I
      WHERE workspace_id = $1 AND id = $2 AND created_operation_id = $3 AND revision <> $4',
    TG_TABLE_NAME)
    INTO sibling_count
    USING NEW.workspace_id, NEW.id, NEW.created_operation_id, NEW.revision;
  IF sibling_count <> 0 THEN
    RAISE EXCEPTION '% % operation % already revised this target', target_kind, NEW.id,
      NEW.created_operation_id
      USING ERRCODE = 'integrity_constraint_violation';
  END IF;

  RETURN NULL;
END $$;

CREATE CONSTRAINT TRIGGER evidence_relationships_review_guard
  AFTER INSERT ON evidence_relationships DEFERRABLE INITIALLY DEFERRED
  FOR EACH ROW EXECUTE FUNCTION review_status_guard();
CREATE CONSTRAINT TRIGGER findings_review_guard
  AFTER INSERT ON findings DEFERRABLE INITIALLY DEFERRED
  FOR EACH ROW EXECUTE FUNCTION review_status_guard();
CREATE CONSTRAINT TRIGGER decisions_review_guard
  AFTER INSERT ON decisions DEFERRABLE INITIALLY DEFERRED
  FOR EACH ROW EXECUTE FUNCTION review_status_guard();
