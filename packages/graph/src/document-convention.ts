// Mirror of docs/agents/document-convention.md, served by graph_guide. A test keeps them equal.
export const DOCUMENT_CONVENTION = `# Document convention

How agents write cboard documents (product definition section 5, ADR 0002). The server serves the
same rules through \`graph_guide\`; keep both in step.

## What a document is

- A document is an ordered set of \`document_page\` nodes in the \`documents\` layer, written for a
  person to read top to bottom. The graph stays the source of truth; documents are a reading layer.
- Core documents: \`prd\`, \`research\`, \`plan\`, \`handoff\`. You may add pages to them and create further
  documents (for example \`architecture\`) when the graph holds enough knowledge for one.
- Every document starts with an **Overview** page: two or three paragraphs on what the document
  covers and the current state, then a table of contents.
- Pages nest at most one level (subpage \`part_of\` page). At most 8 top-level pages per document and
  8 subpages per page. Set \`order\` (integer) on every page.

## Standard pages

| Document | Pages |
| --- | --- |
| PRD | Overview · Requirements and acceptance · Decisions · Risks and open issues |
| Research | Overview · Questions and findings · Ideas · Sources |
| Plan | Overview · Milestones and tasks · Risks |
| Handoff | Overview · Current state · History |

## Writing

- Audience: the owner or a new teammate who has not read the graph. Plain language, present tense,
  short paragraphs. Explain why, not only what.
- Headings: \`##\` and \`###\` only (the page title is the heading above them).
- At most about 1,500 words per page. Split into subpages rather than writing longer pages.
- No node ids, SHAs, provenance, node types or status words like "req"/"choice" in the text. Status
  that matters to a reader is written as words ("still open", "decided on 12 November").
- Never state anything the graph does not hold. Mark open questions and disagreements as open; keep
  both sides of a \`contradicts\` edge.

## Citations

- Cite inline with \`[[cite:<node-uuid>]]\` right after the sentence or paragraph it supports. Every
  paragraph that states a project fact cites at least one knowledge node.
- Cite knowledge nodes only. Never cite another document page.
- Add a \`derived_from\` edge from the page to each cited node (the Reviewer checks they match).
- The Reviewer rejects a page that cites a missing node, a node the page may not show, or a page. It
  warns \`UNCITED_PARAGRAPH\` on factual paragraphs with no citation.

## Keeping documents current

- A page is stale when a node it cites changed after the page was written. \`graph_health\` lists
  stale pages.
- Refresh stale pages at a handoff or the end of a session, and after a decision, merge or status
  change that touches cited nodes. Refresh by submitting a revision of the page, not a new page.
- When a page no longer fits the graph, withdraw it with a reason rather than leaving it stale.
`;
