---
status: accepted
---
# Compact historical imported code revisions to stay on the Free plan

The owner chose Free-only hosting on November 14, 2026. The cboard database measured
198,063,795 bytes that morning, and an earlier audit counted 41,775 superseded code revisions
among 47,569 node rows. Those counts identify a retention candidate without establishing
reclaimable disk space. The accepted design compacts historical importer-owned code revisions while
preserving the current graph, stable repository identities and knowledge history.

The owner approved the Free-only budget and retention exception on November 14, 2026.
Maintenance implementation remains pending the dry run and recovery evidence below.

## Retention boundary

A candidate node revision must belong to the project-context layer, have repository provenance,
match a known code-sync namespace, and differ from the revision selected by its logical node's
current head. An edge revision must likewise differ from its current head, carry matching
`contextNamespace` ownership and repository provenance, and join confirmed importer-owned code
nodes. Ambiguous ownership keeps the revision outside the candidate set. The policy applies
equally to every connected repository.

Retain every logical node and edge head, including heads with superseded, merged or withdrawn
lifecycle. Retain their selected revision rows and provenance, identity mappings, contribution
digests and receipts, and all knowledge, document and whiteboard records. A lifecycle value of
superseded alone does not establish eligibility. Current inactive heads let later code syncs
revive stable identities.

## Historical read contract

This ADR narrows the retained-withdrawn-revision requirement in section 4 (D-25) and the
snapshot-per-commit requirement for code context (D-18) to permit compaction of eligible
historical imported code revisions. Current logical state and non-code
history remain retained.

`GraphReader.changedSince` currently enumerates historical node and edge revisions. Compaction
must record the affected retained-history boundary and return a structured retention-gap result
when a request could include removed code history. Clients recover through a complete current-head
snapshot. A successful response must communicate any missing history. Normal head reads and
head-based deltas must keep their existing revision and access semantics.

## Execution and evidence

Begin with a read-only dry run grouped by project, repository namespace, type and lifecycle.
Report candidate revision and provenance counts, current head exclusions, ownership ambiguities,
and storage estimates. Include dependency checks for receipts, identities and any historical
references. Actual reclaimed disk and backup egress need measurement after maintenance.

The schema enforces append-only graph records with immutable-delete triggers. A reviewed,
owner-run maintenance mechanism must enforce the accepted eligibility rules and record an audit
receipt while preserving runtime immutability. The implementation must handle concurrent
contributions, retries and rollback consistently. Production execution follows review of the
retention exception, a successful dry run and a tested recovery path.

On a disposable restored database, demonstrate identical current node/edge reads, preserved
access boundaries, identical contribution replay receipts, full and cached code sync, inactive
identity revival, explicit retention gaps and a successful backup/restore. Measure storage and
traffic savings before claiming the Free limits are sustainable.

## Considered options

- Retain every code revision indefinitely. Repeated syncs continue to consume storage and make
  full backups grow.
- Supabase Pro. Excluded by the owner's Free-only budget decision.

Weekly backups and GraphView delta merging reduce traffic alongside this retention
work. They are delivered separately through [PR #179](https://github.com/codyn06/cboard/pull/179).

## Source contracts

- [Canonical graph requirements](../product-definition.md)
- [Revision tables, heads and immutable records](../../packages/postgres/migrations/006_typed_graph.sql)
- [Current-head visibility](../../packages/graph/src/visibility.ts)
- [Historical change reads](../../packages/graph/src/read.ts)
- [Contribution replay and atomic application](../../packages/graph/src/contributions.ts)
- [Code-sync reconciliation and ownership](../../packages/code-context/src/api.ts)
