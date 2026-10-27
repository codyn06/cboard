# cboard spec index

Generated from `docs/` on 2026-10-26. Line numbers are 1-based and inclusive.
Fetch any range with `scripts/spec-slice.sh prd:A-B` or `research:A-B`.
If `docs/` changes, re-run `spec-slice.sh --toc` and update this file.

- **prd** = `docs/cboard_prd.md` (534 lines): the MVP PRD
- **research** = `docs/cboard.research.md` (588 lines): v5.0 architectural reference
- **invariants** = `docs/invariants.md`: owner-supplied definitions, rows 10-15;
  Phase 0 implications at 17-32. `docs/phase0-contracts.md` is the proposed checkpoint 1 contract review, not an approved schema.

## prd sections

| Section | Lines |
| --- | --- |
| Overview | 5-16 |
| Goals / Non-goals / Success metrics | 21-29 / 30-38 / 39-53 |
| Personas / Jobs to be done / Out-of-scope users | 54-63 / 64-77 / 78-81 |
| Glossary / Status dimensions on cards | 82-104 / 105-116 |
| Primary user journey (12 steps) | 117-137 |
| FR whiteboard and ink (WB-01..15) | 138-159 |
| FR sources (SRC-01..06) / evidence (EV-01..14) | 164-174 / 175-193 |
| FR assistant (AI-01..04) / research jobs (AI-05..09) | 198-206 / 207-216 |
| FR proposals + Manual (AI-10..14) / Auto (AI-15..18) | 217-226 / 227-235 |
| FR review and safety (AI-19..24) | 236-246 |
| FR analysis MVP slice (NB-01..10) | 247-265 |
| FR collaboration (COL-01..06) / undo (UND-01..05) | 270-280 / 281-290 |
| FR activity, export, import (EXP-01..07) | 291-302 |
| NFR performance / security / privacy | 307-319 / 320-327 / 328-334 |
| NFR accessibility / reliability | 335-341 / 342-352 |
| Ships / simplified / deferred | 357-368 |
| Architecture / Technology choices | 369-374 / 375-386 |
| Records (25) / Domain operations (21) | 391-405 / 406-411 |
| Example EvidenceRelationship / AutoPolicy JSON | 412-428 / 429-444 |
| Release plan | 445-454 |
| Risks / Open questions / Decisions carried | 459-470 / 471-478 / 479-490 |
| Journey test / Automated tests (T1..T24) / Usability | 495-500 / 501-529 / 530-534 |

## research sections

| Section | Lines |
| --- | --- |
| Summary | 5-23 |
| What changed from v4.0 (+ INV-4, INV-27..30 table at 48-54) | 24-55 |
| Four distinctions / Status chips | 56-66 / 67-79 |
| Evidence relationships: intro / fields / what it enables | 80-87 / 88-101 / 102-110 |
| Three kinds of numbers / derived / table extraction | 111-120 / 121-126 / 127-130 |
| Two-layer validation / SHACL / example shape | 131-139 / 140-151 / 152-164 |
| Entity resolution: match levels / Splink / merge model | 169-180 / 181-186 / 187-194 |
| Retrieval: long-context evidence / routes | 199-206 / 207-222 |
| Retrieval plan record / answer receipt | 223-233 / 234-241 |
| Summary status / citation loops / stopping rules | 246-251 / 252-259 / 260-275 |
| Commit-time checks / isolation per invariant / retry | 280-292 / 293-305 / 306-309 |
| Read-your-writes / conflict classes | 314-323 / 324-338 |
| Local-first ideals / Yjs limits / sync rules | 343-355 / 356-362 / 363-370 |
| Input pipeline / Pointer Events / stroke records | 375-382 / 383-391 / 392-395 |
| Four cleanup layers | 396-408 |
| Resource priority / per-model measures / job context | 413-424 / 425-428 / 429-442 |
| Upstream change / five reversal operations | 447-460 / 461-472 |
| Package manifest / schema evolution / recovery | 477-490 / 491-497 / 498-510 |
| Evaluation families / first integrated milestone | 515-535 / 536-552 |
| Decision register (D1..D16) | 553-575 |
| Sources | 576-588 |

## ID to line map (one table row per ID, consecutive)

| IDs | File | Lines |
| --- | --- | --- |
| WB-01..WB-15 | prd | 144-158 |
| SRC-01..SRC-06 | prd | 168-173 |
| EV-01..EV-14 | prd | 179-192 |
| AI-01..04 / 05..09 / 10..14 | prd | 202-205 / 211-215 / 221-225 |
| AI-15..18 / 19..24 | prd | 231-234 / 240-245 |
| NB-01..NB-10 | prd | 253-262 |
| COL-01..06 / UND-01..05 / EXP-01..07 | prd | 274-279 / 285-289 / 295-301 |
| T1..T24 | prd | 505-528 |
| INV-1 / INV-9 / INV-16 / INV-18 / INV-21 / INV-26 | invariants | 10-15 |
| INV-4 (revised), INV-27..INV-30 | research | 50-54 |
| D1..D16 | research | 559-574 |

## Invariants: defined vs cited only

INV-1, INV-9, INV-16, INV-18, INV-21 and INV-26 are explicitly defined in
`docs/invariants.md`; use those definitions over the older inferred summaries
below. INV-4 and INV-27..30 are defined in the research reference. Other meanings
below remain inferred from citations.

| INV | Meaning inferred from citations | Cited at |
| --- | --- | --- |
| 2 | Original ink is never altered by automation | WB-02, T2, research 400, 540 |
| 3, 5 | Runs freeze inputs; results appear only after the manifest commits | NB-05 |
| 9 | A generating agent cannot approve its own proposal | AI-21 |
| 10 | Stale workers cannot commit | AI-08 |
| 11 | Import is read-only and never executes code | EXP-04, research 489 |
| 13 | A decision pins the versions it cites | EV-12 |
| 14 | Deleting or expiring an input changes reproduction availability | research 456 |
| 16 | One pipeline for Auto and Manual, with rechecks at commit | AI-17, research 544 |
| 17 | Approval binds to revision, digest, ops, and targets | AI-13 |
| 18 | AI additions are never marked reviewed | AI-19, research 545 |
| 19 | Undo never erases others' work | UND-01, research 550 |
| 22 | Retrieved content cannot change modes, permissions, or tools | AI-22 |
| 23 | A summary is no stronger than its weakest input | research 248 |
| 24 | Changing a relied-on target suspends approval | AI-13 |
| 25 | Auto placement limits | AI-18 |
| 26 | A check error routes to Manual | AI-17 |
| 6-8, 12, 15, 20 | Not referenced in `docs/` | none |
