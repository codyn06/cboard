CREATE EXTENSION IF NOT EXISTS pg_trgm;

CREATE TABLE graph_node_types (type text PRIMARY KEY, layer text NOT NULL);
INSERT INTO graph_node_types(type,layer) VALUES
('question','research'),('source','research'),('excerpt','research'),('claim','research'),
('hypothesis','research'),('idea','research'),('requirement','planning'),('acceptance_criterion','planning'),
('decision','planning'),('plan','planning'),('milestone','planning'),('task','planning'),('risk','planning'),
('open_issue','planning'),('status_update','handoff'),('handoff_note','handoff'),('board_interpretation','whiteboard'),
('repository','project_context'),('module','project_context'),('file','project_context'),('symbol','project_context'),
('dependency','project_context'),('config','project_context');
CREATE TABLE graph_relation_types(type text PRIMARY KEY);
INSERT INTO graph_relation_types(type) VALUES
('supports'),('contradicts'),('qualifies'),('derived_from'),('answers'),('implements'),('depends_on'),
('blocks'),('supersedes'),('part_of'),('mentions'),('contains'),('imports'),('calls'),('references'),('tests'),('amends');

CREATE TABLE graph_sequences(project_id uuid PRIMARY KEY REFERENCES projects(id), revision bigint NOT NULL CHECK(revision>=0));
CREATE TABLE graph_contributions(project_id uuid NOT NULL REFERENCES projects(id), id text NOT NULL,
  actor_id uuid NOT NULL, digest text NOT NULL, receipt jsonb NOT NULL, graph_revision bigint NOT NULL,
  applied_by text NOT NULL DEFAULT 'Reviewer' CHECK(applied_by='Reviewer'),
  created_at timestamptz NOT NULL DEFAULT now(), PRIMARY KEY(project_id,id));
CREATE TABLE graph_node_heads(project_id uuid NOT NULL REFERENCES projects(id), id uuid NOT NULL,
  revision integer NOT NULL CHECK(revision>0), PRIMARY KEY(project_id,id));
CREATE TABLE graph_edge_heads(project_id uuid NOT NULL REFERENCES projects(id), id uuid NOT NULL,
  revision integer NOT NULL CHECK(revision>0), PRIMARY KEY(project_id,id));
CREATE TABLE graph_nodes(project_id uuid NOT NULL, id uuid NOT NULL, revision integer NOT NULL CHECK(revision>0),
  type text NOT NULL REFERENCES graph_node_types(type), title text NOT NULL CHECK(octet_length(title)<=1200),
  body text NOT NULL CHECK(octet_length(body)<=8192), aliases text[] NOT NULL, status text,
  namespace text NOT NULL, client_key text, properties jsonb NOT NULL,
  derivation text NOT NULL CHECK(derivation IN ('extracted','inferred','ambiguous')),
  lifecycle text NOT NULL CHECK(lifecycle IN ('active','superseded','merged_into','withdrawn')),
  reason text, merged_into uuid, created_by uuid NOT NULL, contribution_id text NOT NULL,
  graph_revision bigint NOT NULL, created_at timestamptz NOT NULL DEFAULT now(),
  search tsvector GENERATED ALWAYS AS (to_tsvector('english',title || ' ' || body)) STORED,
  PRIMARY KEY(project_id,id,revision),
  FOREIGN KEY(project_id,id) REFERENCES graph_node_heads(project_id,id) DEFERRABLE INITIALLY DEFERRED,
  FOREIGN KEY(project_id,contribution_id) REFERENCES graph_contributions(project_id,id) DEFERRABLE INITIALLY DEFERRED,
  FOREIGN KEY(project_id,merged_into) REFERENCES graph_node_heads(project_id,id) DEFERRABLE INITIALLY DEFERRED,
  CHECK(lifecycle <> 'withdrawn' OR length(trim(reason))>0),
  CHECK((lifecycle='merged_into')=(merged_into IS NOT NULL)));
ALTER TABLE graph_node_heads ADD FOREIGN KEY(project_id,id,revision) REFERENCES graph_nodes(project_id,id,revision) DEFERRABLE INITIALLY DEFERRED;
CREATE TABLE graph_edges(project_id uuid NOT NULL, id uuid NOT NULL, revision integer NOT NULL CHECK(revision>0),
  type text NOT NULL REFERENCES graph_relation_types(type), from_id uuid NOT NULL, to_id uuid NOT NULL,
  properties jsonb NOT NULL, derivation text NOT NULL CHECK(derivation IN ('extracted','inferred','ambiguous')),
  lifecycle text NOT NULL CHECK(lifecycle IN ('active','superseded','merged_into','withdrawn')),
  reason text, created_by uuid NOT NULL, contribution_id text NOT NULL, graph_revision bigint NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(), PRIMARY KEY(project_id,id,revision),
  FOREIGN KEY(project_id,id) REFERENCES graph_edge_heads(project_id,id) DEFERRABLE INITIALLY DEFERRED,
  FOREIGN KEY(project_id,from_id) REFERENCES graph_node_heads(project_id,id) DEFERRABLE INITIALLY DEFERRED,
  FOREIGN KEY(project_id,to_id) REFERENCES graph_node_heads(project_id,id) DEFERRABLE INITIALLY DEFERRED,
  FOREIGN KEY(project_id,contribution_id) REFERENCES graph_contributions(project_id,id) DEFERRABLE INITIALLY DEFERRED,
  CHECK(lifecycle <> 'withdrawn' OR length(trim(reason))>0));
ALTER TABLE graph_edge_heads ADD FOREIGN KEY(project_id,id,revision) REFERENCES graph_edges(project_id,id,revision) DEFERRABLE INITIALLY DEFERRED;
CREATE TABLE graph_node_provenance(project_id uuid NOT NULL,id uuid NOT NULL,revision integer NOT NULL,
  ordinal integer NOT NULL, locator jsonb NOT NULL, PRIMARY KEY(project_id,id,revision,ordinal),
  FOREIGN KEY(project_id,id,revision) REFERENCES graph_nodes(project_id,id,revision));
CREATE TABLE graph_edge_provenance(project_id uuid NOT NULL,id uuid NOT NULL,revision integer NOT NULL,
  ordinal integer NOT NULL, locator jsonb NOT NULL, PRIMARY KEY(project_id,id,revision,ordinal),
  FOREIGN KEY(project_id,id,revision) REFERENCES graph_edges(project_id,id,revision));
CREATE TABLE graph_identities(project_id uuid NOT NULL,id uuid NOT NULL,namespace text NOT NULL,client_key text NOT NULL,
  PRIMARY KEY(project_id,namespace,client_key), FOREIGN KEY(project_id,id) REFERENCES graph_node_heads(project_id,id));
CREATE INDEX graph_nodes_search ON graph_nodes USING gin(search);
CREATE INDEX graph_nodes_similarity ON graph_nodes USING gin(lower(title) gin_trgm_ops);
CREATE INDEX graph_edges_from ON graph_edges(project_id,from_id);
CREATE INDEX graph_edges_to ON graph_edges(project_id,to_id);
CREATE INDEX graph_nodes_changed ON graph_nodes(project_id,graph_revision);
CREATE INDEX graph_edges_changed ON graph_edges(project_id,graph_revision);

CREATE FUNCTION graph_head_advance() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  IF NEW.id<>OLD.id OR NEW.project_id<>OLD.project_id OR NEW.revision<>OLD.revision+1 THEN
    RAISE EXCEPTION 'graph head may only advance one revision' USING ERRCODE='integrity_constraint_violation';
  END IF; RETURN NEW;
END $$;
DO $$ DECLARE name text; BEGIN
  FOREACH name IN ARRAY ARRAY['graph_nodes','graph_edges','graph_contributions','graph_node_provenance','graph_edge_provenance','graph_identities'] LOOP
    EXECUTE format('CREATE TRIGGER immutable BEFORE UPDATE OR DELETE ON %I FOR EACH ROW EXECUTE FUNCTION deny_mutation()',name);
    EXECUTE format('CREATE TRIGGER no_truncate BEFORE TRUNCATE ON %I FOR EACH STATEMENT EXECUTE FUNCTION deny_mutation()',name);
    EXECUTE format('GRANT SELECT, INSERT ON %I TO cboard_runtime',name);
  END LOOP;
  FOREACH name IN ARRAY ARRAY['graph_node_heads','graph_edge_heads'] LOOP
    EXECUTE format('CREATE TRIGGER advance BEFORE UPDATE ON %I FOR EACH ROW EXECUTE FUNCTION graph_head_advance()',name);
    EXECUTE format('CREATE TRIGGER no_delete BEFORE DELETE ON %I FOR EACH ROW EXECUTE FUNCTION deny_mutation()',name);
    EXECUTE format('CREATE TRIGGER no_truncate BEFORE TRUNCATE ON %I FOR EACH STATEMENT EXECUTE FUNCTION deny_mutation()',name);
    EXECUTE format('GRANT SELECT, INSERT, UPDATE ON %I TO cboard_runtime',name);
  END LOOP;
END $$;
GRANT SELECT ON graph_node_types,graph_relation_types TO cboard_runtime;
GRANT SELECT,INSERT,UPDATE ON graph_sequences TO cboard_runtime;
REVOKE ALL ON graph_node_types,graph_relation_types,graph_sequences,graph_nodes,graph_edges,graph_contributions,
  graph_node_provenance,graph_edge_provenance,graph_identities,graph_node_heads,graph_edge_heads FROM PUBLIC;
