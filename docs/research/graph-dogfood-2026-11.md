# cboard graph dogfood: Phase A

Date: 2026-11-03. Status: **owner review; Phase B has not started**.
Repository baseline: `7471edb004e2956a5c50a633020779d6c1c2ca7a` on
`feat/graph-first`, including importer commits `8308ea6` and `7471edb`.
Canonical requirements remain [product-definition.md](../product-definition.md).
The vocabulary below is a proposal, not an owner decision or a registry change.

Follow-up: the owner approved this vocabulary, agent withdrawal with a reason,
and graph-first delivery on 2026-11-03 (D-23–D-25). The separate Claude Code
model-service check was explicitly deferred. The observations below retain the
original Phase A snapshot; production progress is recorded separately.

## Method and evidence

Reran the original ten questions against the existing prototype's local
`http://127.0.0.1:5400/mcp`, project `proj_cboard`. The deterministic SDK client
made **39 read calls**: 35 calls for the questions and four generated-view calls.
Codex assessed the returned data and wrote the answers below. No graph writes,
imports, token changes, production implementation or application inference were
performed in this evaluation.

- [Complete tool requests and responses](evidence/graph-dogfood-2026-11/mcp-transcript.json).
  Records Q1–Q10 preserve each question, tool arguments and complete returned
  content, including the server's own truncation indicators. `views` contains the
  four generated Markdown responses. A complete transcript does not imply that
  a bounded tool response contains the whole graph.
- [Local read-only runner](evidence/graph-dogfood-2026-11/run.mjs).
  Run from this checkout with Node and installed dependencies:
  `node docs/research/evidence/graph-dogfood-2026-11/run.mjs <private-mcp-config.json>`.
  It reads `mcpServers.cboard.headers` from the supplied private configuration;
  that file and its bearer token are excluded from the evidence. The runner
  accepts only a loopback destination and uses no external model service.
- Read-only static audit of the registry, importer, extractor, provenance and
  renderer supplemented the MCP observations. Findings from source inspection
  are distinguished from graph answers below.

**Client-evidence limitation:** these are SDK/MCP transcripts, not successful
Claude Code answer sessions. The old scratchpad transcripts were partial. An
attempt to restart Claude Code retried without producing answers; it was stopped.
Automatic approval review rejected an unsandboxed restart because graph content
would be sent to Anthropic's external model service. The user then confirmed that
Claude Code was stopped. A successful real Claude Code session remains pending
explicit approval of that data transfer. This report does not claim that client
acceptance check passed.

The local state inventory separately confirmed **865 nodes and 1,121 edges**:
162 documentation nodes / 145 documentation edges, plus 703 code nodes / 978 code
edges. Types present: 84 requirements (including acceptance rows), 22 decisions,
15 tasks, nine open issues, three risks, four sources, 25 claims, three repository
roots, 120 files and 580 symbols. These counts come from a read-only inventory of
the prototype state, not an unbounded MCP query. No status or handoff nodes exist.

## The ten questions

### Q1. What blocks T6? Direct/transitive dependencies and status

**Answered as a plan dependency question.** T6 (`n_633f75a08543`) directly
`depends_on` T3 (`n_e85c972a8ce7`), which depends on T2
(`n_c35cd2196c83`), which depends on T1 (`n_d54d29194fdb`). All four have
imported status `planned`. T2's body qualifies its T1 dependency: “not strictly;
can run alongside.” These are planned prerequisites, not observed execution
blockers. The graph contains no live progress evidence that proves any is
currently blocked or completed.

The task-only query returned all task dependency edges, allowing local traversal
to T1. A neighbourhood query at depth two alone cannot reach T1 from T6. Need
directed, relation-filtered paths and explicit optional/conditional dependency
metadata. Phase B's proposed graph-first order would change this baseline chain;
it has not been recorded as D-23 yet.

### Q2. Which decisions changed the board model?

**Answered.** The decision query returned all 22 decisions without truncation.
D-1 (`n_3eb197ceec3e`) reopened the canvas choice; D-8 (`n_13920cd9d9d9`)
confirmed Excalidraw and custom WebSocket sync. D-6 (`n_71b582c19055`)
separates reviewed graph writes from direct AI-board writes; D-7
(`n_b5c75fa8c0dc`) rejects stale agent edits. D-9 (`n_6aad740d2f5e`)
protects human-created elements on either board. D-19 (`n_e7ccef31132a`)
introduces multiple named boards and management rules; D-20
(`n_363f066a3314`) preserves agent control of agent-created elements with fresh
versions; D-21 (`n_54969ae219e3`) requires sync acknowledgements. D-22
(`n_0e12d9a873d2`) makes AI-board sources optional for agents too.

The answer requires reading decision bodies and amendment context; there is no
structured “current effective decision” projection.

### Q3. Where is refusal of agent writes to a human board enforced?

**Partly answered; implementation enforcement is not proved by the graph.**
AT-3 (`n_b40e01e2ec6c`) states the intended no-tool/API/Cedar/DB boundary.
Code searches locate `applyAgentOps`, `server/boards.ts`, line 203
(`n_34e4e1eb7879`), and `can`, `server/policy.ts`
(`n_76387b08de9e`). These paths are relative to the imported `mvp` root,
meaning `prototypes/mvp/`, not the checkout root.

Symbol nodes contain names and locators, without function bodies or enforcement
links to AT-3. They cannot establish where each refusal actually happens or prove
that a production Cedar rule or database guard exists. Do not substitute the
planned AT-3 text for implemented safeguards. Need fully qualified repository
paths, source excerpts and agent-authored `implements` links with provenance.

### Q4. What is still open or deferred?

**Answered for imported requirements, not live owner decisions.** All nine
`open_issue` nodes were returned: inference/hosting/data licensing (OD-1), hosted
identity/OAuth (OD-2), grants/sub-scopes (OD-3), anonymous quotas (OD-4), canvas
performance/accessibility (OD-5), image uploads (OD-6), withdrawal authority (OD-7),
hosted repository connector timing (OD-8), and graph vocabulary/layers (OD-9).
For example OD-7 is `n_e40e75c777a7`, OD-9 `n_cbea98148d12`.

Searching `deferred` finds T10 (`n_6de21aa39f60`), T12 (`n_43aebff37fdb`),
inference requirements, social features, version history/PRs and hosted-client
work. There is no status filter, so a text search is only a discovery aid; it
does not guarantee every deferred item is found. Follow-up status/handoff
contributions are necessary to keep this answer current.

### Q5. Which acceptance tests does T9 cover?

**Answered, with weak typing.** T9 (`n_566448f502eb`) has `references` links
to AT-6 (`n_f257cf15bbf8`), AT-7 (`n_14735bc57b98`) and AT-8
(`n_23e594f88237`): non-conflicting contributions auto-apply without human
approval; conflicting contributions reject atomically with structured details
and allow a corrected resubmission; applied content equals submitted content
apart from server metadata. Their test kinds are Integration, Integration + MCP,
and Unit/property respectively. These are acceptance specifications, not test
results. The same `references` relation also leads to D-14/D-16/D-17, so clients
must classify the targets themselves. Acceptance rows are typed `requirement`.
The `AT-` text query found the imported acceptance-row convention.

### Q6. What did D-22 amend?

**Answered.** D-22 (`n_0e12d9a873d2`) has an outgoing `qualifies` edge to
D-19 (`n_e7ccef31132a`). Sources are optional for everyone, including agents;
when supplied they must be existing, non-archived human boards of the same
project. AI-board sources fail `SCHEMA`; missing/other-project sources fail
`NOT_FOUND`. Other D-19/D-20 rules remain. This is a scoped amendment, not a
replacement of D-19. The current edge cannot encode that scope structurally.

### Q7. Which risks or decisions touch MCP/access control?

**Answered by broad retrieval and reading, with no topic linkage.** The explicit
MCP risk (`n_ef96dbd2bc3c`) is client revision compatibility. D-4
(`n_eee0bd7399c3`) names clients and D-11 (`n_cb4224b261ef`) defers hosted
clients. Relevant permission decisions include D-6/7/9/14/17/19/20/22 (board
write boundaries, contribution application, agent-only graph writing and board
management). Open issues OD-2/3/4 address identity, grant scope and quotas.

An `access` text query over decisions/risks returned nothing; a broad
decision/risk/open-issue query recovered the material. Lexical matching is not
semantic topic coverage. The graph does not yet connect these requirements to
their implementing policy code or acceptance criteria consistently.

### Q8. Where is queryGraph implemented, and what calls it?

**Partly answered.** The symbol is `n_9a84d38cffd5`, `server/graph.ts`, line
190 under the `mvp` root. Its containing file (`n_207bf3498262`) has incoming
`imports` from `server/contributions.ts`, `server/http.ts` and `server/mcp.ts`.
Those are file imports, not proven calls to `queryGraph`; the symbol has only a
`contains` edge. No caller list can be established. Need AST-based symbol
references/calls, with inferred resolution labelled, and full repository/commit
locators. The registry already permits `calls`; extraction is the gap.

### Q9. What is T3's status and acceptance?

**Answered as imported plan state.** T3 (`n_e85c972a8ce7`) is `planned` and
depends on T2. It requires agent clients/grants, hashed expiring/revocable PATs,
Reviewer/Anonymous principals, Cedar surface/scope rules, policy-matrix tests for
every permission cell and denial on the next request after revocation. No result
or status update proves current implementation or test completion.

### Q10. What changed most recently, and which nodes came from the latest contribution?

**Not answerable reliably through the exposed reads.** Status/handoff search is
empty. The 300-node project-context query is truncated; ordinary queries sort
oldest-first and offer no cursor or descending order. Returned node provenance
contains contribution IDs, but there is no contribution listing, latest revision
head, changed-since query, or contribution-to-created-node lookup. Knowing an ID
allows receipt lookup; it does not discover the latest one. Maximum timestamps
in a partial result cannot establish recency across the project.

## Retrieval changes needed for Phase B

1. Exact stable-key/alias lookup; status and lifecycle filters; relation type and
   direction filters. Current substring matching searches title/body/aliases and
   produces noisy matches (`T3` finds tasks that merely mention T3).
2. Bounded `paths(from, to, maxDepth)` with a specified relation/direction and
   explicit cycle/truncation reporting. Distinguish hard, optional and conditional
   dependencies without inventing a “blocked” status from them.
3. A graph revision head and bounded `changedSince(revision)`, ordered activity or
   contribution discovery, and a receipt's affected-node/edge IDs. Keep these
   visibility-filtered; timestamps alone are not revision cursors.
4. Shared node/edge/byte budgets with honest truncation and continuation. Avoid
   silently turning a large result into a generic notice. `get_graph_node` and
   `query_graph` cap a body at 2,000 characters; preserve a way to retrieve the
   remaining content/source excerpt when it exceeds that cap.
5. An explicit graph coverage/snapshot indicator so “not imported”, “not found”,
   “not permitted” and “not implemented” are not confused. Identity must include
   the repository/root namespace, not just a relative path.

## Provenance and extraction findings

Documentation provenance includes path, line range and exact baseline commit,
but embeds lines/commit in free-text `detail`. Contribution provenance is added
by the server. Production should validate structured locators per node **and
edge revision**: repository identity, commit, checkout-relative path, start/end
lines; URL/excerpt/contribution IDs; or board/element/version.

The code script records relative file paths and symbol start lines, without a
commit or end range. Three independently scanned roots (`packages`, `apps`,
`mvp`) make a path such as `server/graph.ts` ambiguous without root context.
Containment edges have contribution provenance, but no source locator from the
extractor. These code nodes do not meet the production snapshot/provenance
requirements simply because they loaded successfully.

Static inspection confirms the extractor uses regexes for exported TypeScript
symbols and relative imports. It does not implement tree-sitter, JavaScript
coverage, modules/config/dependencies, symbol call resolution, or removed-symbol
supersession. Existing registry entries for those concepts are not extraction
evidence. Stable repository-scoped client keys, per-commit snapshots, duplicate
resolution/edge repair and supersession of disappeared entities belong in T6c.

Research imports provide source-file nodes and selected findings; referenced
sections do not all have resolvable excerpt/section targets. Prefer existing
`source`/`excerpt` nodes with heading/line locators over a new document record.
Historical source sections also contain superseded requirements. Preserve the
history while making the canonical/current interpretation explicit.

## View findings

All four `render_view` calls succeeded. Returned Markdown lengths were 42,194
(PRD), 15,025 (Research), 16,967 (Plan), and 239 (Handoff); none reached the
90,000-character transport cap. Handoff correctly has no content yet.

Static inspection and the returned Markdown show:

- PRD includes acceptance rows as ordinary requirements, and historical decisions
  without amendment/supersession context. Plan omits task acceptance links;
  Research omits importer-produced `derived_from` source relationships.
- Markdown links node IDs but does not print their source locators. Every view
  needs provenance citations and links back to graph detail.
- Handoff currently lists all notes newest-first; it does not resolve a current
  superseding chain. This dataset cannot exercise that behaviour.
- `renderView` assembles all matching nodes; the MCP wrapper only slices oversized
  Markdown. Production needs bounded sections, truncation metadata and continuation.
  The generated Markdown MCP response also lacks the graph response's untrusted
  content wrapper; apply that boundary consistently.

No browser interaction, visual graph assessment, touch/device pass, or responsive
layout test was performed. Node overload, neighbour expansion, provenance drawer,
legend and contradiction highlighting still require visual validation in T6b.

## Proposed final vocabulary for owner confirmation

Retain the five layers and existing names, with the following final proposal:

| Layer                      | Proposed node types                                                                                      |
| -------------------------- | -------------------------------------------------------------------------------------------------------- |
| Research                   | `question`, `source`, `excerpt`, `claim` (display: Claim/Finding), `hypothesis`, `idea`                  |
| Planning                   | `requirement`, **`acceptance_criterion`**, `decision`, `plan`, `milestone`, `task`, `risk`, `open_issue` |
| Handoff/status             | `status_update`, `handoff_note`                                                                          |
| Whiteboard                 | `board_interpretation`                                                                                   |
| Project context (optional) | `repository`, `module`, `file`, `symbol`, `dependency`, `config`                                         |

Represent evidence links as provenance-bearing `supports`, `contradicts` and
`qualifies` **edges**, rather than a separate `evidence_link` node. Use `contradicts`
as the stored name for “challenges”. The current dataset has no `evidence_link`
nodes to convert. If an evidence link needs its own annotation, attach structured
edge properties/provenance instead of maintaining two representations.

Retain `supports`, `contradicts`, `qualifies`, `derived_from`, `answers`,
`implements`, `depends_on`, `blocks`, `supersedes`, `part_of`, `mentions`,
`contains`, `imports`, `calls`, `references`; add:

- **`tests`**: acceptance criterion → task deliverable or requirement. This
  describes the acceptance obligation, not a test run or verified truth. Convert
  imported AT-* requirements to `acceptance_criterion`; replace their generic
  task references with this typed relationship. Test outcomes remain separate
  future evidence, not a new milestone node type proposed here.
- **`amends`**: newer decision → older decision, with required scope and rationale
  describing the affected rule. Reserve `supersedes` for complete replacement;
  partial graph/document policy replacements need scope too. Keep `qualifies`
  for evidentiary qualification. Review historical edges during migration rather
  than interpreting existing whole-node supersession as blanket invalidation.

Use schema fields, rather than additional node types, for decision options,
answer/rationale/consequences, dependency strength, provenance locators, symbol
kind and derivation. Every decision should distinguish “not recorded” options or
rationale from invented alternatives. Extracted facts and agent inferences must
remain distinguishable on nodes and edges.

Separate lifecycle (`active`, `superseded`, `merged_into`, `withdrawn`) from
type-specific progress/resolution status. A task imported as `planned` is not a
current completion claim. Status/handoff notes are time-stamped and explicitly
superseding. Do not add a universal “verified” status.

**Withdrawal proposal:** agents withdraw with a required reason through the
contribution path; withdrawn revisions remain stored and are hidden by default,
with authorized reads able to include them. Humans continue to request changes
through agents and can revoke tokens. Direct owner graph writes would require
an explicit change to D-17, not an implementation shortcut.

## Validation and handoff

Completed: ten local MCP question transcripts, four generated views, read-only
state inventory, and an independent read-only source audit. Prettier passed for
all three deliverables using `--ignore-path .gitignore` because the default
Prettier configuration excludes docs. `node --check` passed for the runner.
Transcript validation confirmed all ten question records, 39 read-only calls,
no MCP tool errors, parseable graph JSON and no configuration bearer token in
the deliverables. ESLint reported the runner ignored by the repo's docs exclusion;
that is not a lint pass. `git diff --check` passed (the new files remain untracked).
No production acceptance tests are claimed; no application code changed.

Pending: successful Claude Code client evidence, browser/device checks, importer
rerun/idempotency demonstration in this resumed session, and all production
Phase B implementation/acceptance work. The old state backup remains untouched.
No worktrees were removed, and global `~/.claude/agents/wf-*.md` files were not
edited. The audit brief did require a first-call Graphify query with an absolute
graph path; the query reported the undated output path, so selection of the
dated graph was not established by that audit.

**Stop for owner review:** confirm the proposed vocabulary (especially
`acceptance_criterion`, `tests`, scoped `amends`, and edge-only evidence links),
the withdrawal rule, and graph-first Phase B order. After confirmation, record
D-23 and reconcile T1/T3/T6 dependencies before starting the production slice.
Questions before the board waves remain image-upload scope, measurable canvas
performance/accessibility targets, grant granularity and anonymous quotas; hosted
identity and inference stay deferred as already specified.
