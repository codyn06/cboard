# Final changed-code audit

Read-only audit, 2026-10-27; Graphify query followed by source reads. No new
invariant violations found. No code changed after audit except formatting of
role-config.test.ts; assertions are identical.

- `tests/browser/serve.js:15` and `playwright.config.ts:55`: strict explicit ports,
  no server reuse, root cwd, watcher/HMR disabled only in test servers.
- `tests/browser/perf-cases.ts:105`: active durable-save threshold still 100 ms;
  full-refresh baseline remains separate. Failure diagnostic recording is data only.
- `tests/browser/custom-board.spec.ts:802`: 50,000 accepted samples, exact value/order
  equality, contiguous chunk indices, refused-point exclusion, retry and recovered
  new stroke remain asserted. No timeout increase. Test-only dispatch cost reduced.
- `tests/integration/global-setup.ts:41`: role attributes/memberships validated;
  current_user/session_user must both match direct login. No shared role DDL.
  Random database name is generated internally; teardown targets only that database.
- `scripts/test-postgres-isolated.js`: data-directory identity checked before role
  provisioning. Only the freshly initialized cluster is stopped. Recursive removal
  checks temp-directory boundaries and preserves data if stopping fails.
- README and package script match behavior; no dependency or canonical schema change.

INV-2 projection stamp-skip and partially durable backpressure coverage limits
remain. INV-18 DB guard remains consistency-only with trusted service. Final
run05 automated performance failure is not an invariant audit pass or device caveat.
