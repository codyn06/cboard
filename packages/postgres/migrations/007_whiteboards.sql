-- Whiteboards (T2). Named whiteboard_* because 001 already owns the legacy Phase-0 `boards`
-- tables (deferred, untouched). Product docs call these "boards".
-- DB backstop for the human-board rule: agents never write human boards (also enforced by
-- tool, operation service, Cedar and sync server). D-19 default boards, D-20 agent control of
-- agent-created elements only, D-22 optional AI-board sources.

CREATE TABLE whiteboards (
 id uuid PRIMARY KEY, project_id uuid NOT NULL REFERENCES projects(id),
 surface text NOT NULL CHECK (surface IN ('human','ai')),
 name text NOT NULL CHECK (length(trim(name)) BETWEEN 1 AND 200),
 archived boolean NOT NULL DEFAULT false,
 created_by uuid NOT NULL, created_by_kind text NOT NULL CHECK (created_by_kind IN ('human','agent','system')),
 source_board_ids uuid[], created_at timestamptz NOT NULL DEFAULT now(),
 CHECK (surface = 'ai' OR source_board_ids IS NULL)
);
CREATE INDEX whiteboards_project ON whiteboards(project_id);

CREATE TABLE whiteboard_seq (board_id uuid PRIMARY KEY REFERENCES whiteboards(id), seq bigint NOT NULL CHECK (seq >= 0));

CREATE TABLE whiteboard_elements (
 board_id uuid NOT NULL REFERENCES whiteboards(id),
 element_id text NOT NULL CHECK (length(element_id) BETWEEN 1 AND 128),
 version integer NOT NULL CHECK (version >= 1), version_nonce integer NOT NULL,
 index text, -- fractional index; server-assigned for agent elements (prototype finding)
 is_deleted boolean NOT NULL DEFAULT false,
 data jsonb NOT NULL CHECK (octet_length(data::text) <= 262144),
 author_kind text NOT NULL CHECK (author_kind IN ('human','agent')), author_id uuid NOT NULL,
 last_editor_kind text NOT NULL CHECK (last_editor_kind IN ('human','agent')), last_editor_id uuid NOT NULL,
 last_human_edit_at timestamptz, derived_from jsonb, seq bigint NOT NULL,
 PRIMARY KEY (board_id, element_id)
);
CREATE INDEX whiteboard_elements_seq ON whiteboard_elements(board_id, seq);

CREATE TABLE whiteboard_element_log (
 board_id uuid NOT NULL, element_id text NOT NULL, seq bigint NOT NULL, version integer NOT NULL,
 editor_kind text NOT NULL, editor_id uuid NOT NULL, is_deleted boolean NOT NULL, data jsonb NOT NULL,
 logged_at timestamptz NOT NULL DEFAULT now(), PRIMARY KEY (board_id, seq)
);

CREATE TABLE whiteboard_files (
 board_id uuid NOT NULL REFERENCES whiteboards(id),
 sha256 text NOT NULL CHECK (sha256 ~ '^[0-9a-f]{64}$'),
 mime text NOT NULL CHECK (mime IN ('image/png','image/jpeg','image/webp','image/gif')),
 byte_size integer NOT NULL CHECK (byte_size BETWEEN 1 AND 5242880),
 data bytea NOT NULL, created_by uuid NOT NULL,
 author_kind text NOT NULL CHECK (author_kind IN ('human','agent')),
 created_at timestamptz NOT NULL DEFAULT now(),
 CHECK (octet_length(data) = byte_size), CHECK (sha256 = encode(sha256(data), 'hex')),
 PRIMARY KEY (board_id, sha256)
);

-- Boards: identity/surface immutable, agents create AI boards only, sources are human boards
-- of the same project.
CREATE FUNCTION whiteboard_guard() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  IF TG_OP = 'UPDATE' AND (NEW.id <> OLD.id OR NEW.project_id <> OLD.project_id OR NEW.surface <> OLD.surface
      OR NEW.created_by <> OLD.created_by OR NEW.created_by_kind <> OLD.created_by_kind) THEN
    RAISE EXCEPTION 'whiteboard identity and surface are immutable' USING ERRCODE = 'integrity_constraint_violation';
  END IF;
  IF TG_OP = 'INSERT' AND NEW.created_by_kind = 'agent' AND NEW.surface = 'human' THEN
    RAISE EXCEPTION 'an agent cannot create a human board' USING ERRCODE = 'insufficient_privilege';
  END IF;
  IF NEW.source_board_ids IS NOT NULL AND EXISTS (
      SELECT 1 FROM unnest(NEW.source_board_ids) s(id) WHERE NOT EXISTS (
        SELECT 1 FROM whiteboards b WHERE b.id = s.id AND b.project_id = NEW.project_id AND b.surface = 'human')) THEN
    RAISE EXCEPTION 'invalid source board: sources must be human boards of the same project'
      USING ERRCODE = 'integrity_constraint_violation';
  END IF;
  RETURN NEW;
END $$;
CREATE TRIGGER guard BEFORE INSERT OR UPDATE ON whiteboards FOR EACH ROW EXECUTE FUNCTION whiteboard_guard();

CREATE FUNCTION whiteboard_seq_init() RETURNS trigger LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public AS $$
BEGIN INSERT INTO whiteboard_seq(board_id, seq) VALUES (NEW.id, 0); RETURN NULL; END $$;
CREATE TRIGGER seq_init AFTER INSERT ON whiteboards FOR EACH ROW EXECUTE FUNCTION whiteboard_seq_init();

CREATE FUNCTION whiteboard_keep_human() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  IF NOT EXISTS (SELECT 1 FROM whiteboards WHERE project_id = NEW.project_id AND surface = 'human' AND NOT archived) THEN
    RAISE EXCEPTION 'a project must keep at least one non-archived human board'
      USING ERRCODE = 'integrity_constraint_violation';
  END IF;
  RETURN NULL;
END $$;
CREATE CONSTRAINT TRIGGER keep_human AFTER UPDATE ON whiteboards DEFERRABLE INITIALLY DEFERRED
 FOR EACH ROW WHEN (NEW.archived AND NEW.surface = 'human') EXECUTE FUNCTION whiteboard_keep_human();

-- D-19: every project gets one human and one AI board.
CREATE FUNCTION project_default_boards() RETURNS trigger LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public AS $$
BEGIN
  INSERT INTO whiteboards(id, project_id, surface, name, created_by, created_by_kind) VALUES
   (gen_random_uuid(), NEW.id, 'human', 'Human board', NEW.owner_id, 'system'),
   (gen_random_uuid(), NEW.id, 'ai', 'AI board', NEW.owner_id, 'system');
  RETURN NULL;
END $$;
CREATE TRIGGER default_boards AFTER INSERT ON projects FOR EACH ROW EXECUTE FUNCTION project_default_boards();
INSERT INTO whiteboards(id, project_id, surface, name, created_by, created_by_kind)
 SELECT gen_random_uuid(), p.id, s.surface, s.name, p.owner_id, 'system' FROM projects p
 CROSS JOIN (VALUES ('human','Human board'), ('ai','AI board')) s(surface, name);

-- Elements: human-board rule, D-20, monotonic version, immutable creator, server-assigned seq.
CREATE FUNCTION whiteboard_element_guard() RETURNS trigger LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public AS $$
DECLARE board_surface text;
BEGIN
  IF TG_OP = 'INSERT' THEN
    NEW.last_editor_kind := NEW.author_kind; NEW.last_editor_id := NEW.author_id;
  ELSIF NEW.board_id <> OLD.board_id OR NEW.element_id <> OLD.element_id
      OR NEW.author_kind <> OLD.author_kind OR NEW.author_id <> OLD.author_id THEN
    RAISE EXCEPTION 'element identity and creator are immutable' USING ERRCODE = 'integrity_constraint_violation';
  END IF;
  SELECT surface INTO STRICT board_surface FROM whiteboards WHERE id = NEW.board_id;
  IF board_surface = 'human' AND NEW.last_editor_kind = 'agent' THEN
    RAISE EXCEPTION 'agents cannot write human boards' USING ERRCODE = 'insufficient_privilege';
  END IF;
  IF TG_OP = 'UPDATE' THEN
    IF NEW.version <= OLD.version THEN
      RAISE EXCEPTION 'element version must increase' USING ERRCODE = 'integrity_constraint_violation';
    END IF;
    IF NEW.last_editor_kind = 'agent' AND OLD.author_kind = 'human' THEN
      RAISE EXCEPTION 'agents cannot modify a human-created element' USING ERRCODE = 'insufficient_privilege';
    END IF;
  END IF;
  IF NEW.last_editor_kind = 'human' THEN NEW.last_human_edit_at := now();
  ELSIF TG_OP = 'INSERT' THEN NEW.last_human_edit_at := NULL;
  ELSE NEW.last_human_edit_at := OLD.last_human_edit_at; END IF;
  UPDATE whiteboard_seq SET seq = seq + 1 WHERE board_id = NEW.board_id RETURNING seq INTO STRICT NEW.seq;
  RETURN NEW;
END $$;
CREATE TRIGGER guard BEFORE INSERT OR UPDATE ON whiteboard_elements FOR EACH ROW EXECUTE FUNCTION whiteboard_element_guard();

CREATE FUNCTION whiteboard_element_log_write() RETURNS trigger LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public AS $$
BEGIN
  INSERT INTO whiteboard_element_log(board_id, element_id, seq, version, editor_kind, editor_id, is_deleted, data)
  VALUES (NEW.board_id, NEW.element_id, NEW.seq, NEW.version, NEW.last_editor_kind, NEW.last_editor_id, NEW.is_deleted, NEW.data);
  RETURN NULL;
END $$;
CREATE TRIGGER log AFTER INSERT OR UPDATE ON whiteboard_elements FOR EACH ROW EXECUTE FUNCTION whiteboard_element_log_write();

-- Files: human-board rule and a 50 MB per-project quota (serialized per project).
CREATE FUNCTION whiteboard_file_guard() RETURNS trigger LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public AS $$
DECLARE board_surface text; board_project uuid; used bigint;
BEGIN
  SELECT surface, project_id INTO STRICT board_surface, board_project FROM whiteboards WHERE id = NEW.board_id;
  IF board_surface = 'human' AND NEW.author_kind = 'agent' THEN
    RAISE EXCEPTION 'agents cannot write human boards' USING ERRCODE = 'insufficient_privilege';
  END IF;
  PERFORM pg_advisory_xact_lock(hashtextextended('whiteboard_files:' || board_project::text, 0));
  SELECT coalesce(sum(f.byte_size), 0) INTO used FROM whiteboard_files f
   JOIN whiteboards b ON b.id = f.board_id WHERE b.project_id = board_project;
  IF used + NEW.byte_size > 52428800 THEN
    RAISE EXCEPTION 'project upload quota exceeded (50 MB)' USING ERRCODE = 'check_violation';
  END IF;
  RETURN NEW;
END $$;
CREATE TRIGGER guard BEFORE INSERT ON whiteboard_files FOR EACH ROW EXECUTE FUNCTION whiteboard_file_guard();

DO $$ DECLARE name text; BEGIN
  FOREACH name IN ARRAY ARRAY['whiteboard_files','whiteboard_element_log'] LOOP
    EXECUTE format('CREATE TRIGGER immutable BEFORE UPDATE OR DELETE ON %I FOR EACH ROW EXECUTE FUNCTION deny_mutation()', name);
    EXECUTE format('CREATE TRIGGER no_truncate BEFORE TRUNCATE ON %I FOR EACH STATEMENT EXECUTE FUNCTION deny_mutation()', name);
  END LOOP;
END $$;

REVOKE ALL ON whiteboards, whiteboard_seq, whiteboard_elements, whiteboard_element_log, whiteboard_files FROM PUBLIC;
REVOKE ALL ON FUNCTION whiteboard_seq_init(), project_default_boards(), whiteboard_element_guard(),
 whiteboard_element_log_write(), whiteboard_file_guard() FROM PUBLIC;
GRANT SELECT, INSERT ON whiteboards TO cboard_runtime;
GRANT UPDATE (name, archived, source_board_ids) ON whiteboards TO cboard_runtime;
GRANT SELECT ON whiteboard_seq TO cboard_runtime;
GRANT SELECT, INSERT, UPDATE ON whiteboard_elements TO cboard_runtime;
GRANT SELECT, INSERT ON whiteboard_files TO cboard_runtime;
-- whiteboard_element_log is internal: no runtime grants.
