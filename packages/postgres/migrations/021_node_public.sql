-- Publish gate (#192, owner decision 2026-11-22 "opt-in notes"). On a public project a hand-written
-- graph node is visible to readers without project context (anonymous callers, agents with a token
-- for another project) only when it has a row here. Presence means public. Repo-derived nodes and
-- project_context-layer nodes stay hidden from those readers and are never marked: the API and the
-- contribution layer refuse it, and the read predicate (graph/visibility.ts) hides them anyway.
-- The mark belongs to the node, not a revision, so revisions keep it. Members always see every node.
-- set_by is the user id for people and the agent client id for agents, as for journal entries.

CREATE TABLE graph_node_public (
 project_id uuid NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
 node_id uuid NOT NULL,
 set_by_kind text NOT NULL CHECK (set_by_kind IN ('human','agent')),
 set_by uuid NOT NULL,
 set_at timestamptz NOT NULL DEFAULT now(),
 -- Graph revision at which the mark was set (as for a contribution), so changed_since reports a newly
 -- published node to readers without project context. Backfilled marks are 0: nothing changed for them.
 graph_revision bigint NOT NULL,
 PRIMARY KEY (project_id, node_id)
);

-- Current public projects keep showing what they show today: every existing head node that is neither
-- repo-derived nor project context is marked public, on behalf of the project owner.
INSERT INTO graph_node_public(project_id, node_id, set_by_kind, set_by, graph_revision)
SELECT g.project_id, g.id, 'human', p.owner_id, 0
 FROM graph_nodes g
 JOIN graph_node_heads h USING (project_id, id, revision)
 JOIN graph_node_types t USING (type)
 JOIN projects p ON p.id = g.project_id
 WHERE p.visibility = 'public' AND t.layer <> 'project_context'
 AND NOT EXISTS (SELECT 1 FROM graph_node_provenance pr
   WHERE (pr.project_id, pr.id, pr.revision) = (g.project_id, g.id, g.revision)
   AND pr.locator->>'kind' = 'repo');

-- After the backfill, so archived public projects migrate. Marks are removed by project deletion (cascade).
CREATE TRIGGER archived_guard BEFORE INSERT ON graph_node_public
 FOR EACH ROW EXECUTE FUNCTION cboard_archived_guard_project();

REVOKE ALL ON graph_node_public FROM PUBLIC;
GRANT SELECT, INSERT, DELETE ON graph_node_public TO cboard_runtime;
