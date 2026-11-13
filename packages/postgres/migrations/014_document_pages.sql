-- #148 documents: agent-written document pages in their own layer (ADR 0002).
INSERT INTO graph_node_types(type,layer) VALUES ('document_page','documents');

-- Pages are prose up to 32 KB; every other node type keeps the 8 KB body limit.
ALTER TABLE graph_nodes DROP CONSTRAINT graph_nodes_body_check;
ALTER TABLE graph_nodes ADD CONSTRAINT graph_nodes_body_check
  CHECK(octet_length(body) <= CASE WHEN type='document_page' THEN 32768 ELSE 8192 END);
