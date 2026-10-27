# cboard

Collaborative AI research whiteboard backed by a research graph. Phase 0 builds the
operation service, revisions, Cedar authorization and canvas prototypes. See
`AGENTS.md` for conventions and `docs/phase0-contracts.md` for the contracts.

## Setup

Requires Node.js 24+ and a local PostgreSQL (17 used for Phase 0).

```sh
npm install
export CBOARD_PG_ADMIN_URL=postgres://postgres:<password>@localhost:5432/postgres
npm run format:check && npm run lint && npm test   # test runs tsc -b first
```

`npm test` recreates a throwaway `cboard_test` database, applies migrations as the
migration owner and runs the suite as the least-privilege `cboard_runtime` role.
`CBOARD_PG_ADMIN_URL` must point at a superuser; it is never read by product code.

## Packages

| Package                      | Purpose                                                          |
| ---------------------------- | ---------------------------------------------------------------- |
| `packages/contracts`         | Records, envelope, receipts, reason codes, validator/evaluator seams |
| `packages/authorization`     | Cedar policy set and evaluator (cedar-wasm) behind an interface   |
| `packages/postgres`          | Migrations, append-only store, transaction adapter (private)      |
| `packages/operation-service` | The only semantic writer: the 15 named operations                 |
