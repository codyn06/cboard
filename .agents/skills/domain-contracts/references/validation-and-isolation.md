# Validation, number kinds, and isolation

Source: `docs/cboard.research.md` 111-164 and 276-338.

## Two validation layers (INV-30, EV-07, D1 leaning)

| Layer | Checks | Decided by | On failure |
| --- | --- | --- | --- |
| Structural | Referenced objects exist; allowed endpoint types; required fields; compatible revisions; well-formed units and IDs; complete dependency groups | Deterministic rule engine | Proposal blocked with a repair list |
| Evidence assessment | Passage supports the claim; qualifications kept; sources independent; method fits; contrary evidence considered | Model suggestion plus human review | Marked disputed, qualified, or needs review |

Structural reports use SHACL's shape, without RDF (D1 leaning: application rules
with SHACL-style reports):

```text
ValidationReport { conforms: bool, shapes_revision, results: [
  { focus_node, path, value, source_shape, constraint, severity, message } ] }
severity: Violation -> block | Warning -> route to Manual | Info -> note
```

- `conforms` is true only when there are no results at all.
- Validators never mutate the proposal or the graph.
- Shapes are versioned data. A report names the shapes revision it used.
- Query-style rules (cross-object) are named SQL or graph queries that emit the
  same result format.
- UI copy: "Structure OK" is fine. "Verified", "Checked", and a green check badge
  are forbidden for structural results.

Example shape (research 154-163): `evidence_ref` exactly 1 of Excerpt, TableCell,
or ResultReference. `claim_ref` exactly 1 ClaimRevision. `type` in supports,
challenges, qualifies, contextualizes. `explanation` at least 20 characters (Warning).
`scope` at most 1. Closed.

## Three number kinds (INV-4 revised, EV-06, T18)

| Kind | Required reference | Display |
| --- | --- | --- |
| Computed in workspace | `ResultReference` to a committed Result | Links to result and run |
| Reported by a source | Anchored Excerpt or table cell on a stored snapshot | Links to the passage |
| Hypothetical | Explicit scenario label with stated inputs | Shown as a scenario, never as a finding value |

- A derived number (for example, a difference between two reported values) is
  computed by a recorded run with the excerpts as inputs. It becomes kind 1 with
  lineage back to the excerpts. Never compute it as arithmetic in prose.
- If table headers or units could not be parsed, the table is "extraction
  uncertain". Its cells cannot support a finding until a person confirms them.
- Never fabricate a Run or Result to hold an externally reported number.

## Isolation per invariant (D4 leaning)

| Invariant shape | Mechanism |
| --- | --- |
| Single-object precondition ("still at revision 7") | Read Committed + `UPDATE ... WHERE id=$1 AND revision=$2`; 0 rows means stale |
| Multi-object rule ("no approved op's targets changed") | `SERIALIZABLE` transaction, or `SELECT ... FOR UPDATE` on the targets |
| Append-only (runs, evaluations, audit, outbox) | Read Committed inserts with unique keys |
| Stable read-only reports | `SERIALIZABLE READ ONLY DEFERRABLE` |

### SQLSTATE 40001 retry rules

- Retry the whole transaction from the start: validation plus commit only.
- Never repeat research, model calls, or analysis execution on retry.
- Don't trust data read inside a serializable transaction until it commits.
- Keep transactions small. Use `READ ONLY` where possible. Pool connections. Drop
  explicit locks that SSI already covers.
- Bound retries with jittered backoff. On exhaustion, surface a conflict rather
  than looping.
- Under SQLite (if D9 picks it), writes are already serial. Run the same check
  list anyway.
- No blanket "Serializable everywhere". Each invariant names the mechanism that
  protects it.

## Conflict classes (COL-04, T19)

| Conflict | Response |
| --- | --- |
| Unrelated layout changed | Recalculate placement; no review |
| Target text changed | Keep both revisions or request semantic review |
| Source already exists | Reuse canonical identity where the match level allows |
| Claim nearly duplicates another | Propose relationship or merge |
| Permission revoked | Block |
| Finding superseded | Rebase only with explicit semantic validation |
| Approved proposal changed | Require new approval |
| Worker lease expired | Reject stale commit |

Auto-rebase only when the intended operation is provably unchanged. A clean text
merge is not evidence of a correct semantic merge.

## Projections

Projections carry watermarks. After a commit, the author sees one of three things:
the canonical object directly, a session overlay of their own commits, or
"index updating" with the expected lag (COL-06). Consumers are idempotent by
operation ID.
