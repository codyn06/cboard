---
status: accepted
---
# Documents are agent-written graph pages with checked citations

Documents were first generated from the graph, and read like a database export. They are now prose pages
that agents write through `submit_contribution` as `document_page` nodes, in a separate documents layer
organised for people to read (document, Overview page, pages and one level of subpages).

The server still calls no AI model: agents write the prose, and the deterministic Reviewer checks that
every citation names an existing knowledge node the page may show. Pages never feed back into knowledge:
default graph queries leave them out, and nothing cites a page. Freshness is computed on read: a page
whose cited nodes changed after it was written is shown as stale. Owner decision 2026-11-12.

## Considered options

- Deterministic grouped templates: no new content type and always current, but still reads like a
  listing rather than a document.
- Prose written by a model on the server: needs inference, which cboard does not have.
- Separate document tables and tool: cleaner graph, but duplicates review, provenance and versioning.
