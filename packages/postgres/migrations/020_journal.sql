-- Project journal (owner decision 2026-11-22). Each project has two journals in their own store,
-- "human" and "ai" (outside the graph: people never write graph records, D-17). Mirrors the human
-- and AI boards of 007: agents never write the human journal and people never write the AI one,
-- enforced by CHECK below, by the API, the MCP tools and Cedar (journal.read / journal.write).
-- author_id is the user id for people and the agent client id for agents, as for board elements.
-- Entries are never hard-deleted by the runtime: "delete" sets archived_at (soft delete, as boards
-- are archived), and an archived entry can no longer change. Archived projects are read-only
-- through the shared 015 trigger. Rows go with the project through cboard_delete_project.

CREATE FUNCTION journal_tags_valid(tags text[]) RETURNS boolean LANGUAGE sql IMMUTABLE AS $$
  SELECT coalesce(cardinality(tags) <= 10, false)
     AND NOT EXISTS (SELECT 1 FROM unnest(tags) t(v) WHERE v IS NULL OR char_length(v) NOT BETWEEN 1 AND 40)
$$;

CREATE TABLE journal_entries (
 id uuid PRIMARY KEY,
 project_id uuid NOT NULL REFERENCES projects(id),
 journal text NOT NULL CHECK (journal IN ('human','ai')),
 author_kind text NOT NULL CHECK (author_kind IN ('human','agent')),
 author_id uuid NOT NULL,
 kind text NOT NULL CHECK (kind IN ('did','plan','idea','note')),
 title text NOT NULL CHECK (char_length(title) BETWEEN 1 AND 200 AND btrim(title) <> ''),
 body_md text NOT NULL DEFAULT '' CHECK (char_length(body_md) <= 20000),
 tags text[] NOT NULL DEFAULT '{}' CHECK (journal_tags_valid(tags)),
 done_at timestamptz,
 archived_at timestamptz,
 created_at timestamptz NOT NULL DEFAULT now(),
 updated_at timestamptz NOT NULL DEFAULT now(),
 CHECK ((journal = 'human') = (author_kind = 'human')),
 CHECK (done_at IS NULL OR kind = 'plan')
);
CREATE INDEX journal_entries_list ON journal_entries(project_id, journal, created_at DESC, id DESC);

-- Identity, side, author and kind are immutable; an archived entry is frozen; updated_at is server time.
CREATE FUNCTION journal_entry_guard() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  IF TG_OP = 'UPDATE' THEN
    IF NEW.id <> OLD.id OR NEW.project_id <> OLD.project_id OR NEW.journal <> OLD.journal
       OR NEW.author_kind <> OLD.author_kind OR NEW.author_id <> OLD.author_id
       OR NEW.kind <> OLD.kind OR NEW.created_at <> OLD.created_at THEN
      RAISE EXCEPTION 'journal entry identity, side, author and kind are immutable'
        USING ERRCODE = 'integrity_constraint_violation';
    END IF;
    IF OLD.archived_at IS NOT NULL THEN
      RAISE EXCEPTION 'an archived journal entry cannot change' USING ERRCODE = 'integrity_constraint_violation';
    END IF;
  END IF;
  NEW.updated_at := now();
  RETURN NEW;
END $$;
CREATE TRIGGER guard BEFORE INSERT OR UPDATE ON journal_entries
 FOR EACH ROW EXECUTE FUNCTION journal_entry_guard();
CREATE TRIGGER archived_guard BEFORE INSERT OR UPDATE ON journal_entries
 FOR EACH ROW EXECUTE FUNCTION cboard_archived_guard_project();

REVOKE ALL ON journal_entries FROM PUBLIC;
REVOKE ALL ON FUNCTION journal_tags_valid(text[]), journal_entry_guard() FROM PUBLIC;
GRANT SELECT, INSERT ON journal_entries TO cboard_runtime;
GRANT UPDATE (title, body_md, tags, done_at, archived_at) ON journal_entries TO cboard_runtime;
GRANT EXECUTE ON FUNCTION journal_tags_valid(text[]) TO cboard_runtime;

-- cboard_delete_project (013) with one added line: the project's journal entries go first.
-- Permanent. Refuses unless the project is archived and the name matches exactly.
CREATE OR REPLACE FUNCTION cboard_delete_project(p_actor uuid, p_project uuid, p_confirm_name text)
 RETURNS void LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public AS $$
DECLARE
 v_project projects := cboard_lifecycle_project(p_actor, p_project);
 v_clients uuid[];
BEGIN
 IF v_project.archived_at IS NULL THEN
  RAISE EXCEPTION 'archive the project before deleting it' USING ERRCODE = 'CB409';
 END IF;
 IF p_confirm_name IS DISTINCT FROM v_project.title THEN
  RAISE EXCEPTION 'confirmation name does not match' USING ERRCODE = 'CB400';
 END IF;
 PERFORM set_config('cboard.project_delete', p_project::text, true);
 -- Journal entries (019) have no append-only guard and nothing points at them.
 DELETE FROM journal_entries WHERE project_id = p_project;
 -- Boards: files and log are append-only; elements, sequence and boards follow.
 DELETE FROM whiteboard_element_log
  WHERE board_id IN (SELECT id FROM whiteboards WHERE project_id = p_project);
 DELETE FROM whiteboard_files
  WHERE board_id IN (SELECT id FROM whiteboards WHERE project_id = p_project);
 DELETE FROM whiteboard_elements
  WHERE board_id IN (SELECT id FROM whiteboards WHERE project_id = p_project);
 DELETE FROM whiteboard_seq
  WHERE board_id IN (SELECT id FROM whiteboards WHERE project_id = p_project);
 DELETE FROM whiteboards WHERE project_id = p_project;
 -- Graph. Foreign keys between nodes, edges, heads and contributions are deferred; provenance
 -- and identities are not, so they go first.
 DELETE FROM graph_node_provenance WHERE project_id = p_project;
 DELETE FROM graph_edge_provenance WHERE project_id = p_project;
 DELETE FROM graph_identities WHERE project_id = p_project;
 DELETE FROM graph_edges WHERE project_id = p_project;
 DELETE FROM graph_nodes WHERE project_id = p_project;
 DELETE FROM graph_edge_heads WHERE project_id = p_project;
 DELETE FROM graph_node_heads WHERE project_id = p_project;
 DELETE FROM graph_contributions WHERE project_id = p_project;
 DELETE FROM graph_sequences WHERE project_id = p_project;
 -- Access: device grants point at tokens, tokens at grants, grants at members and clients.
 DELETE FROM device_grants
  WHERE project_id = p_project
     OR token_id IN (SELECT t.id FROM access_tokens t JOIN agent_grants g ON g.id = t.grant_id
                      WHERE g.project_id = p_project);
 DELETE FROM access_tokens
  WHERE grant_id IN (SELECT id FROM agent_grants WHERE project_id = p_project);
 SELECT coalesce(array_agg(DISTINCT client_id), '{}') INTO v_clients
  FROM agent_grants WHERE project_id = p_project;
 DELETE FROM agent_grants WHERE project_id = p_project;
 -- A token's client is created with its grant (010); drop it once no grant uses it.
 DELETE FROM agent_clients c WHERE c.id = ANY (v_clients)
  AND NOT EXISTS (SELECT 1 FROM agent_grants g WHERE g.client_id = c.id);
 DELETE FROM project_invitations WHERE project_id = p_project;
 DELETE FROM project_members WHERE project_id = p_project;
 DELETE FROM projects WHERE id = p_project;
 INSERT INTO project_lifecycle_events(project_id, project_name, action, actor_id)
 VALUES (p_project, v_project.title, 'delete', p_actor);
 PERFORM set_config('cboard.project_delete', '', true);
END $$;
