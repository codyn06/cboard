# Phase 1 A0 checkpoint (shared contracts and migration 003)

Branch `feat/phase1-evidence-loop`, base 28c6722 (origin/main). Local commits only; not pushed.
**A0 is complete and user-accepted. Dependent Phase 1 slices (sources, API, ink, web) are NOT started.**

## Commits
| Hash | Subject | Boundary |
| --- | --- | --- |
| e54fc85 | feat(contracts,ops): A0 shared contracts, submitAsHuman and SealStroke | contracts `{operations,identity,ingestion,index}`; `Tx.strokeChunkDigest`; `service.ts` (submitAsHuman, registry); `ops/board.ts` (sealStroke); identity vectors + unit test; harness action entry; seal-stroke and human-session tests |
| c2706dc | feat(postgres): migration 003 source identities, ingestion ledger and preflight | `003_source_identities.sql`; postgres `{mig003,migrate,cli,index}`; root `migrate` script; mig003 and migrate tests |
| 23be9f7 | fix(ops): enforce envelope expected revisions after target checks | `ctx.ts`; AppendStrokeChunk ordering in `board.ts`; facts ordering in `service.ts`; stale-precondition-race and proposals tests |

## Verification
Run by the finishing agent (2026-10-27) in a throwaway detached checkout with `npm ci` from the lockfile, once per commit (CBOARD_PG_BIN=C:\Program Files\PostgreSQL\17\bin):
- e54fc85: prettier, eslint, typecheck pass; unit 135/135; isolated PostgreSQL 14 files, 279/279.
- c2706dc: same static checks; unit 135/135; isolated 15 files, 294/294.
- 23be9f7: same static checks; unit 135/135; isolated 16 files, 298/298. Final tree equals the prior working tree (line endings ignored).
- With `ctx.ts` reverted to base, exactly two tests failed (COL02_MoveCard_intervening_write_conflicted, COL02_AppendStrokeChunk_intervening_append_conflicted_not_rejected), so the race regressions detect the bug.
- Read-only code review of the `ctx.ts` exception: it applies only after this operation has written the target, every target is already checked in `checkTargets`, errors roll back the whole transaction. Not an independent invariant-auditor run.

Inherited from the previous agent, not re-run or re-derived: the original race reproduction, TypeScript/SQL normalizer parity work (only the vector tests were re-run), DOI `E'\v'` and invalid UTF-16 fixes, credential redaction in repair reports, and the earlier 117/117 and 275/275 results (superseded).
Not run: browser suites, production builds, `npm run migrate -- --check 003` against a real untouched 002 database outside the test suite (it is exercised by `mig003.test.ts`).

## Behavior and decisions to preserve
- `submitAsHuman` rejects actor/session mismatch (UNAUTHENTICATED) before any transaction; `submit(raw)` is unchanged.
- SealStroke writes no points or chunks (INV-2), uses the envelope expected revision; count/revision mismatch is CONFLICTED STALE_PRECONDITION, digest mismatch REJECTED STROKE_DIGEST_MISMATCH.
- Source identity excludes URL credentials; this does not authorize fetching with credentials. Keep credentials out of logs and diagnostics.
- Identity normalization is bounded to 8192 characters (boundary-tested). Both normalizers may reject unconverted Unicode hostnames; the sources slice converts to ASCII with Node built-ins (no new dependency) before normalizing; migration reports unsupported existing values for explicit repair.
- Ingestion lifecycle: `failed` = fetch/parse failure before freezing; frozen input is never replaced or re-fetched; transient submission failure leaves the row frozen for retry; a terminal operation receipt is authoritative and is reported accurately, never as successful incorporation unless ACCEPTED, and terminal rejections are not retried indefinitely.
- parse5 is not installed; it belongs to the sources slice and still needs dependency approval handling per the approved scope.

## Known limitations
- TypeScript and SQL identity normalizers still differ on dot-segment handling, backslashes, shorthand IPv4 and percent-escaped hosts. These are documented deduplication limitations (possible missed or divergent merges); no claim is made that they cannot merge distinct resources.
- Migration 003 repair requires explicit human action for invalid identities or ambiguous ownership; it never selects an owner.
- Outstanding from Phase 0, unchanged: real pens/devices and palm rejection, real IME, Safari/Firefox, device HTTPS trust, dense-frame consistency, partially durable backpressure, real clipboard paste.
