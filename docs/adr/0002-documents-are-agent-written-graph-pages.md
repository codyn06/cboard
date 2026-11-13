---
status: accepted
---
# Documents are agent-written graph pages with checked citations

Supersedes D-16 ("documents are generated views; no document records"). The generated views read
like a database export, so documents are now prose pages that agents write through
`submit_contribution` as `document_page` nodes in a separate documents layer, organised for people
to read (document, Overview page, pages and one level of subpages). D-13 still holds: the server runs
no inference; agents write the prose and the deterministic Reviewer checks that every citation
names an existing knowledge node the page may show. Pages never feed back into knowledge: they are
excluded from default graph queries and nothing cites a page. Freshness is computed on read: a page
whose cited nodes changed after it was written is shown as stale. Owner decision 2026-11-12 (#148).

## Considered options

- Deterministic grouped templates: no new content type and always current, but still reads like a
  listing rather than a document.
- Server-side LLM prose: reverses D-13 and needs inference hosting (OD-1).
- Separate document tables and tool: cleaner graph, but duplicates review, provenance and versioning.
