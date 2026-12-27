-- #275: the child side of the foreign key graph_nodes(project_id, merged_into) -> graph_node_heads. Without it,
-- SQLite read every node of the project for each new head, to look for nodes merged into it.
CREATE INDEX graph_nodes_merged_into ON graph_nodes(project_id, merged_into) WHERE merged_into IS NOT NULL;
