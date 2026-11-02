# Knowledge graph storage, Graphify, and contribution approval

Research date: 2026-11-02. Status: **research and recommendations, not implemented.**
Labels: **Verified** (source given), **Repo** (repository observation at `a0d1476`),
**Rec** (recommendation), **Assumption**.

Owner decisions this note depends on (see `docs/decisions/product-redefinition-2026-11-02.md`):
general typed graph that keeps the evidence types (D-2); graph changes and document edits
from external agents pass through contribution review (D-6).

> **Note 2026-11-02 (owner D-15..D-18).** The graph now **replaces** research, planning and
> handoff documents (D-15); documents are generated read-only views (D-16); humans never
> edit graph nodes, only agents and the code-context extractor write (D-17); and a
> deterministic tree-sitter extractor (`packages/code-context`, plan task T6c) replaces
> Graphify usage for code knowledge (D-18). Consequences for this note: section 6 (Graphify
> import) is optional and secondary; section 7 (documents vs retrieval) is superseded by
> D-16; references to human edits, human approval and document edits in sections 4-5 are
> historical. Current requirements: `../product-definition.md` section 4.

## 1. Summary

- **Rec.** Keep PostgreSQL. Add a general, revisioned typed graph (`graph_nodes`,
  `graph_edges`, `graph_provenance`) beside the existing evidence tables, written only by the
  operation service. No graph database, vector store or queue is needed for the milestone.
- **Rec.** A *contribution* is the existing `Proposal` record with a graph/document patch.
  Automatic approval reuses the existing Auto authority path; human approval reuses
  `ApproveProposal`. The contribution reviewer is a new, separate internal principal kind
  (`Reviewer`), not an `Agent` and not a `Human`.
- **Rec.** Do not install or embed Graphify in the product. Reuse its *ideas* (edge
  confidence vocabulary, source-location provenance, deterministic dedup blocking, bounded
  traversal with a token budget, treating labels as untrusted). Accept Graphify `graph.json`
  as one optional input format that an external agent may convert into a contribution.
- **Rec.** Most structural review is deterministic. A model helps only with (a) "are these two
  entities the same thing?" judgments the deterministic dedup leaves ambiguous and (b)
  composing a merged label/summary *from supplied text only*. Its output is validated before
  apply and can never bypass authorization or the stale-precondition check.

## 2. What the repository already has (Repo)

| Capability | Where | Reuse |
| --- | --- | --- |
| Append-only revisioned records, head pointers, deferred FKs, workspace-scoped keys | `packages/postgres/migrations/001_init.sql` | Same pattern for graph tables |
| Single semantic writer, envelopes with actor, on-behalf-of, expected revisions, idempotency key | `packages/operation-service/src/service.ts`, `envelope.ts` | All graph/document writes |
| Idempotency: unique `(workspace_id, actor_id, idempotency_key)` | `operations_idempotency` index | Contribution resubmission |
| Commits + outbox in one transaction | `commits`, `outbox` | Change feed for UI/MCP status |
| Proposals with `relied_targets`, `patch_digest`, states SUBMITTED/BLOCKED/NEEDS_REVIEW/APPROVED/APPLIED/REJECTED/SUPERSEDED | `proposals` table, `ops/proposals.ts` | Contribution lifecycle |
| Approval bound to patch digest + target revisions; stale -> `STALE_PRECONDITION` | `approvals`, `ops/proposals.ts:231-248, 547-583` | Stale-write protection |
| Auto policy evaluation error -> NEEDS_REVIEW with reason codes, zero graph writes (INV-26) | `ops/proposals.ts:576-583` | Escalation path |
| Cedar: agents propose; cannot review; cannot approve own proposal; Manual apply human-only | `packages/authorization/src/policies.ts` | Extend with Reviewer principal |
| `review_status` guard trigger: review is human-only (INV-18) | `002_review_status_guard.sql` | "Approved" != "verified" |
| Source identity normalization (URL/DOI) for dedup | `003_source_identities.sql` | Source-node identity |

Gap: no generic entity/relationship records, no document records, no full-text search
index, no traversal API, no non-human/non-agent principal for the reviewer.

## 3. Graphify: what it is and what to take

Inspected the installed package `graphifyy` 0.9.97 (the version used to build this repo's
`graphify-out/`) and the repository page.

**Verified facts**
- License: Apache-2.0, with earlier contributions retained under MIT (`NOTICE`:
  "Portions of this software were contributed under the MIT License prior to the relicensing").
  Source: `graphifyy-0.9.97.dist-info/licenses/{LICENSE,LICENSE-MIT,NOTICE}`;
  https://github.com/Graphify-Labs/graphify (accessed 2026-11-02).
- Implementation: Python, NetworkX in-memory graph serialized as node-link JSON
  (`graph.json` keys: `directed, multigraph, graph, nodes, links, hyperedges, built_at_commit`).
- Node required fields: `id, label, file_type, source_file`; file types
  `code, document, paper, image, rationale, concept`. Edge required fields:
  `source, target, relation, confidence, source_file`; confidence in
  `EXTRACTED | INFERRED | AMBIGUOUS` with optional `confidence_score`
  (`graphify/validate.py:4-7`). Edges also carry `source_location` (e.g. `L102`) and `_origin`
  (`ast` vs semantic).
- This repo's graph: 2,605 nodes, 6,509 links; 6,103 EXTRACTED, 406 INFERRED; relations
  dominated by `calls, contains, imports, method, references` (measured from
  `graphify-out/graph.json`, built 2026-11-01).
- Code is parsed deterministically with tree-sitter; documents/images get an LLM "semantic
  pass" run by the developer's assistant or a configured backend (Gemini, Claude, OpenAI,
  Ollama, ...). Source: repository README (accessed 2026-11-02).
- Entity dedup pipeline: exact normalization -> entropy gate -> MinHash/LSH blocking ->
  Jaro-Winkler verification -> same-community boost -> union-find merge (`graphify/dedup.py`).
- Query: term/IDF + trigram scoring to pick seed nodes, BFS/DFS to a depth, induced edges,
  rendered to text under a token budget, labels sanitized because they are attacker-controllable
  in MCP output (`graphify/serve.py:1125-1168`, comment "F-010").
- MCP server: stdio by default and Streamable HTTP; tools `query_graph, get_node,
  get_neighbors, get_community, god_nodes, graph_stats, shortest_path` plus PR tools
  (`serve.py:2307-2427`, `2848-3054`).
- Optional paid "Graphify Cloud" exists; the OSS README states no telemetry; a local query log
  is on by default (`~/.cache/graphify-queries.log`, disable with `GRAPHIFY_QUERY_LOG_DISABLE=1`).

**Reuse / adapt / avoid (Rec)**

| Decision | Item | Why |
| --- | --- | --- |
| Adapt | Edge confidence `EXTRACTED / INFERRED / AMBIGUOUS` as our `derivation` field | Distinguishes "stated in the source" from "inferred by an agent"; maps onto the "approval is not verification" rule |
| Adapt | `source_file` + `source_location` provenance | Becomes a `repo_location` provenance kind: repo, commit SHA, path, line range |
| Adapt | Dedup blocking + string similarity, reimplemented in TypeScript/SQL (`pg_trgm` similarity) | Deterministic candidate generation for duplicate-entity review |
| Adapt | Bounded traversal with seeds, depth limit and output token budget | Scoped `query_graph` for MCP and the answering assistant |
| Adapt | Treat node labels as untrusted when emitted to agents | Prompt-injection hygiene |
| Accept as input | `graph.json` node-link format | An external agent may run Graphify on a repo it can access and submit the result (or a subset) as a contribution; mapping in section 6 |
| Avoid | Embedding Graphify (Python, NetworkX, file-based graph) in the server | Different runtime and storage model; no revisions, auth or concurrency |
| Avoid | Rebuild-on-commit hooks | Owner rule: the graph changes only when an external agent explicitly submits |
| Avoid | Community labels and "god nodes" as facts | Heuristic analytics, not knowledge; may be shown as derived views later |
| Avoid | Graphify Cloud or any hosted service | Not required; would send repository content to a third party |

## 4. Graph storage design (Rec, milestone)

PostgreSQL 17 already provides what the milestone needs: recursive CTEs for bounded
traversal, `tsvector` full-text search, `pg_trgm` trigram similarity (a trusted extension
since PG 13, so the database owner role can create it; verify on the target server) and
Serializable transactions already used by the operation service.

**Verified:** PostgreSQL docs: recursive queries https://www.postgresql.org/docs/17/queries-with.html ;
full text search https://www.postgresql.org/docs/17/textsearch.html ;
pg_trgm (trusted) https://www.postgresql.org/docs/17/pgtrgm.html (accessed 2026-11-02).

Proposed tables (one migration, `004_graph_and_documents.sql`):

- `graph_node_heads` / `graph_nodes` (revisioned): `id, revision, type` (open vocabulary
  validated against a per-project type registry: `concept, idea, plan, question, decision,
  claim_ref, source_ref, repo_entity, board_interpretation, person, ...`), `label`,
  `aliases text[]`, `summary`, `properties jsonb` (size-capped), `status`
  (`active | merged_into | withdrawn`), `merged_into_id`, `created_by`, `created_operation_id`.
  Existing claims/sources/excerpts are referenced by `claim_ref` / `source_ref` nodes with
  real FKs, so the evidence model stays authoritative for evidence (D-2).
- `graph_edge_heads` / `graph_edges` (revisioned): `id, revision, source_id, target_id,
  relation` (registry-validated), `derivation` (`extracted | inferred | ambiguous`),
  `stance` optional (`supports | contradicts | qualifies`) for claim-to-claim relations,
  `properties jsonb`, `status`.
- `graph_provenance` (immutable rows): `subject (node|edge, id, revision)`, `kind`
  (`excerpt | repo_location | board_element | document_section | contribution | external_url`),
  `locator jsonb` (e.g. `{repo, commit, path, lines}` or `{board_id, element_id, element_version}`
  or `{document_id, revision, heading}`), `contribution_id`, `agent_principal`, `on_behalf_of`.
- `documents` (revisioned Markdown, see section 7).
- Indexes: GIN on `to_tsvector(label || aliases || summary)`, GIN trigram on normalized label,
  btree on `(workspace_id, source_id)` and `(workspace_id, target_id)` for edges.

Rules:
- **Identity.** Server mints UUIDv7 node IDs (the existing ID convention). Contributors may
  supply a `client_key` (e.g. Graphify node id or `repo:path#symbol`) stored as an alias with a
  unique `(workspace_id, namespace, client_key)` index, so resubmitting the same repo entity is
  idempotent instead of duplicating.
- **Merges never delete** (INV-28): the merged node gets `status = merged_into` and keeps its
  provenance; edges are re-pointed by new edge revisions; reversal is a new revision.
- **Disagreement is data.** Two claims that contradict each other stay as two nodes joined by a
  `contradicts` edge; the reviewer never collapses them.
- **Bounded retrieval.** `query_graph(text, filters, depth<=2, max_nodes<=50, token_budget)`
  = full-text + trigram seed selection, then a depth-limited recursive CTE, then a size-capped
  serialization that includes each node's provenance summary and derivation. Every read is
  filtered by project membership/visibility before ranking (PRD privacy rule).
- **Deferred:** embeddings/pgvector, graph analytics (communities, centrality), Neo4j export.
  Add only when evaluation shows lexical retrieval fails.

## 5. Contribution lifecycle (Rec)

> **Superseded in part (2026-11-02, owner D-14).** The automatic-approval criteria and
> escalation rules below are history. Graph contributions now always auto-apply unless they
> conflict (stale base, duplicate entity, invalid relationship/schema, oversize); a conflict
> rejects the whole contribution and returns structured details to the agent, which
> re-reads and resubmits. There is no `NEEDS_REVIEW` queue for the graph, and model
> assistance is deferred (D-13). Agent document edits still need human approval.

```
external agent --submit_contribution(patch, relied_targets, idempotency_key)-->
  SubmitProposal (existing op; agent principal, on_behalf_of user)
    -> deterministic validation (schema, registry types, size caps, FK/target existence,
       provenance present, no human-whiteboard targets, relied_targets current)
       fail  -> REJECTED (validation report returned to the agent)
       stale -> BLOCKED/STALE_PRECONDITION (agent re-reads and resubmits)
    -> structural checks: duplicate candidates (normalized/alias match, pg_trgm >= threshold),
       relation endpoint type rules, cycles where forbidden, contradicting-claim detection
    -> classify:
       AUTO-ELIGIBLE  -> Reviewer principal applies under Auto authority (existing ApplyProposal
                         path, rechecked at commit; Cedar + relied_targets recheck)
       NEEDS_MERGE    -> reviewer proposes a structural merge plan (deterministic, or
                         model-assisted when similarity is in the ambiguous band); plan is
                         validated; if valid and within auto criteria -> apply; else escalate
       ESCALATE       -> NEEDS_REVIEW with reason codes; a human approves/rejects in the UI
                         (existing ApproveProposal/RejectProposal)
```

Atomicity: one proposal applies in one Serializable transaction with one commit (existing).
Concurrency: `relied_targets` + patch digest ensure an approval binds to exactly what was
reviewed; any intervening change yields `STALE_PRECONDITION` (existing, tested in
`tests/integration/stale-precondition-race.test.ts`). Idempotency: existing operation key.

### Automatic-approval criteria (proposed; owner to confirm)

Auto-apply only if **all** hold:
1. Deterministic validation passed and every new node/edge carries at least one provenance
   locator.
2. Additive only: creates nodes/edges, adds aliases or provenance; or edits/withdraws records
   *created by the same agent principal* that no human has edited since.
3. No duplicate candidate above the "probable" threshold, **or** the duplicate is an exact
   normalized-label/alias/`client_key` match of the same type (deterministic link, no model).
4. Size within limits (proposed: <= 50 operations, <= 200 KB patch).
5. Does not touch: human-authored records, records a human edited, decisions, documents
   (documents always escalate in the milestone; see 7), visibility/sharing, or another
   project.
6. Project setting "automatic approval" is on (default on for private dev projects).

Escalate to a human when any of: modifies or withdraws human-authored or human-edited
records; merges two existing nodes that both have human edits; model-assisted duplicate
judgment confidence below threshold or model unavailable; contradiction with an existing
claim where the contributor proposes *replacing* rather than adding a `contradicts` edge;
validation repairs would change meaning; deletion-like operations; policy evaluation error
(INV-26 already routes this to NEEDS_REVIEW).

### Where a model helps (and where it must not)

| Task | Deterministic | Model-assisted |
| --- | --- | --- |
| Schema, types, sizes, FKs, permissions, staleness | Yes, only | Never |
| Exact duplicate (normalized label, alias, client_key) | Yes | — |
| Near-duplicate in the ambiguous similarity band | Candidate generation | Same/different/unsure judgment over the two supplied records only, structured output; "unsure" escalates |
| Merged label/summary text | Prefer choosing one existing label + keeping the other as alias | Optional synthesis, accepted only if the no-invention check passes |
| Factual correctness | — | Never; not the reviewer's job |

**No-invention check (deterministic, applied to any model output before apply):** every
string field in the merged output must be either copied verbatim from a supplied record or
composed only of tokens present in the supplied records (after normalization), with a
small allowlist of connective words; numbers, URLs, dates and named entities must appear
verbatim in the inputs; relation types must come from the registry; all IDs must be among
the supplied IDs. Fail -> fall back to the deterministic "keep both labels as aliases"
merge or escalate.

### Labels shown to people

Approval wording: "Added by agent X · Structurally approved by reviewer" (or "by Dana").
Never "verified". Human `RecordReview` remains the only way to show review (INV-9, INV-18,
INV-30).

## 6. Mapping Graphify output into a contribution (Rec, optional and secondary since D-18)

| Graphify | cboard |
| --- | --- |
| node `id` | `client_key` in namespace `graphify:<repo>@<commit>` |
| `label`, `norm_label` | `label`, alias |
| `file_type` code/document/concept/rationale | `type` `repo_entity` / `document_ref` / `concept` / `rationale` |
| `source_file` + `source_location` + `built_at_commit` | `graph_provenance` kind `repo_location` |
| link `relation` | `relation` (registry-mapped; unknown relations rejected or mapped to `related_to`) |
| `confidence` EXTRACTED/INFERRED/AMBIGUOUS | `derivation` extracted/inferred/ambiguous; AMBIGUOUS edges escalate |
| `community`, god nodes | not imported |

Large repo graphs (this repo: 2.6k nodes) must be submitted as filtered subsets (e.g.
modules and public symbols) in batches under the 50-operation limit, or a dedicated bulk
import with the same validation is added later. The agent that runs Graphify does so with
its own access to the repository; cboard never crawls repositories itself.

## 7. Documents vs knowledge retrieval (Rec) - SUPERSEDED by D-16 (documents are generated views)

- Documents are human-facing Markdown records (revisioned), edited by humans in the app
  directly. External agent edits arrive as `propose_document_edit(document_id,
  base_revision, patch)` and go through contribution review (D-6); in the milestone all
  agent document edits escalate to a human (auto-approval for documents is a later decision).
- To edit safely an agent needs `read_document(document_id)` returning the current
  revision; that read is permitted for editing. Knowledge retrieval uses `query_graph`; the
  answering assistant does not read documents directly unless a document has been
  represented in the graph (a `document_ref` node with section provenance).
- A stale `base_revision` is rejected; the agent re-reads (same rule as the AI whiteboard).

## 8. Tests that prove the reviewer does not invent content (Rec)

- Property test: for random supplied record pairs, any merge the reviewer applies has every
  output string traceable to inputs (the no-invention check is itself the oracle).
- Golden cases: duplicate entity merge keeps both labels as aliases and all provenance rows;
  contradictory claims remain two nodes with a `contradicts` edge; stale contribution is
  blocked; contribution editing a human-authored node escalates; model returning extra
  facts is rejected; model unavailable -> escalate, never auto-apply.
- State-diff test: answering assistant run leaves `operations`, `commits`, graph and
  documents unchanged (reuses the planned Q&A isolation test approach in
  `wf/p2qa/checkpoint-a`).

## 9. Open questions for the owner

1. Confirm the automatic-approval criteria in section 5, especially rule 2 (agents may
   auto-edit only their own unedited records) and the 50-operation limit.
2. Should agent document edits ever auto-apply (e.g. typo-scale edits to agent-created
   documents), or always need a human in the first milestone? Recommended: always human.
3. Is a per-project "automatic approval on/off" switch enough, or do you want it per agent?

## Sources (accessed 2026-11-02)

- Graphify repository: https://github.com/Graphify-Labs/graphify
- Installed package `graphifyy` 0.9.97: `graphify/validate.py`, `dedup.py`, `serve.py`,
  `ids.py`, dist-info `LICENSE`, `LICENSE-MIT`, `NOTICE`
- PostgreSQL 17 docs: https://www.postgresql.org/docs/17/queries-with.html,
  https://www.postgresql.org/docs/17/textsearch.html,
  https://www.postgresql.org/docs/17/pgtrgm.html
- Repository: `packages/postgres/migrations/001_init.sql`, `002_review_status_guard.sql`,
  `003_source_identities.sql`, `packages/operation-service/src/ops/proposals.ts`,
  `packages/authorization/src/policies.ts`, `graphify-out/graph.json`
