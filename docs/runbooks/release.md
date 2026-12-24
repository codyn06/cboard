# Release and hotfix runbook

> **Retired (owner decision, 2026-12-24).** Hosted mode is no longer developed, and its code is not on
> `main`. The commands, scripts and workflows below exist only on the `production` branch. This page is
> kept until the last hosted service is shut down and its data is dealt with. Desktop and CLI
> releases use `.github/workflows/release.yml` instead.

Hosted cboard deploys from the long-lived **`production`** branch. `main` is the development
integration branch. Nothing on `main` reaches users until it is released.

The repo is private on GitHub Free, so branch protection is not enforced. Three gates stand in
for it:

- the deploy workflow,
- the `.githooks/pre-push` guard,
- the policy that only the owner authorizes production pushes.

## Pipeline

| Workflow | Trigger | Does |
| --- | --- | --- |
| `ci.yml` | every PR, push to `main` | fast check (format, lint, typecheck) + actionlint; PRs into `production` also run the full tests |
| `deploy.yml` | push to `production`, manual dispatch | checks (full), then migrate, then the Render deploy hook |
| `backup.yml` | weekly Sunday 07:17 UTC, manual dispatch | encrypted `pg_dump` artifact; see [backup.md](backup.md) |

The owner accepted up to seven days of data loss on restore with weekly backups (decision
2026-11-14), assuming scheduled backups succeed.

Each `deploy.yml` stage `needs` the one before it, so if any stage fails, every later stage is
skipped. Migrate runs `npm run supabase:migrate:ci` as `cboard_migrator`: migrations, then the
Data API lockdown, then the grant check, where any finding fails the run. The deploy step calls
the Render deploy hook with `ref=<commit SHA>`, so only a commit that passed checks and
migration is deployed. Render auto-deploy stays **off**, and the service branch is `production`.

Migrations must be forward-only and compatible with the previous release. The old code keeps
running until the new deploy is live.

## Release

1. CI is green on `main`, and the performance budgets pass on a quiet machine:
   `npm run test:browser -- --grep PERF_` (CI skips `PERF_` tests, because shared runners are too
   noisy for them). Close other heavy work first. The budgets stay as they are (owner decision,
   2026-11-13). Since PR #201 (2026-11-22), `PERF_dense_2000_objects` (`durable_save_ms` max,
   100 ms) passes on the owner's development laptop, at 56-81 ms. Excalidraw has the least
   headroom (about 80 ms). If it fails, rerun on a quieter machine before releasing.
2. Open a PR `main → production`: `gh pr create --base production --head main`.
3. The PR runs the full tests. Merge it with **Create a merge commit**. GitHub's rebase and
   squash options rewrite commits, which makes `production` diverge from `main`.
4. The push to `production` runs `deploy.yml`. Watch it with `gh run watch`.

## Hotfix

1. `git switch -c hotfix/<name> origin/production`, fix it, then open a PR into `production`.
2. Merge it. `deploy.yml` deploys it.
3. Bring the fix back with a PR `production → main`.

## Rollback

Code: reset `production` to the previous good commit (needs owner authorization), which deploys
it. Or redeploy that commit from the Render dashboard. A dispatch of `deploy.yml` on
`production` with `dry_run=false` redeploys the current tip. That is the only real deploy
path besides a push. Migrations are not rolled back. Write a forward fix instead.

## Dry runs

`gh workflow run deploy.yml --ref main -f dry_run=true` runs the checks, validates the migrate
inputs without connecting, and prints the commit it would deploy. It needs the Supabase secrets
below. Add `-f force_check_failure=true` to see the checks fail, with migrate and deploy
skipped. Any dispatch that is not on `production` is a dry run, whatever the inputs say. A
dispatch only works for workflows that exist on the default branch.

## Secrets (repository level)

| Name | Required | Source |
| --- | --- | --- |
| `SUPABASE_PROJECT_REF` | yes | Supabase project settings |
| `SUPABASE_POOLER_HOST` | yes | `aws-<n>-<region>.pooler.supabase.com` |
| `SUPABASE_POOLER_PORT` | no | session mode default 5432 |
| `SUPABASE_MIGRATOR_PASSWORD` | yes | `.local/supabase-roles.json` → `migrator.password` |
| `SUPABASE_CA_CERT_PEM` | yes | the downloaded Supabase root CA (PEM text) |
| `RENDER_DEPLOY_HOOK_URL` | yes | Render → service → Settings → Deploy Hook |

Set values with `gh secret set NAME < file`, or run `gh secret set NAME` **in a real terminal**
and paste at the prompt. Without a TTY (for example a `!` command inside an agent session)
`gh` reads empty stdin and silently stores an **empty** secret. The deploy job then fails with
"secret … is not set". Never put a value on the command line or in chat.

The deploy job triggers the deploy and records the Render deploy ID. It does not wait for
`live`, because a Render API key is account-wide and is deliberately kept out of GitHub.
Confirm each deploy in the Render dashboard (or the Render MCP).

### Residual risk

GitHub Free does not offer environments with branch rules for private repos, so these are
repository secrets. Any workflow run on any branch can read them, including a modified
`deploy.yml` on a feature branch. The `DRY_RUN` gate protects against mistakes, not against
someone with push access. Only the owner and owner-directed agents have push access. Moving to
GitHub Pro (or a public repo) would allow a `production` environment restricted to the
`production` branch.

## Local guard

`.githooks/pre-push` (enabled by `scripts/install-git-hooks.sh`, which sets `core.hooksPath`)
refuses pushes to `refs/heads/production`, deletions included. The owner-authorized exception
is `ALLOW_PRODUCTION_PUSH=1 git push …`, used once to create the branch.
