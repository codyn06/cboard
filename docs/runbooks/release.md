# Release and hotfix runbook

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

Each `deploy.yml` stage `needs` the one before it, so if any stage fails, every later stage is
skipped. Migrate runs `npm run supabase:migrate:ci` as `cboard_migrator`: migrations, then the
Data API lockdown, then the grant check, where any finding fails the run. The deploy step calls
the Render deploy hook with `ref=<commit SHA>`, so only a commit that passed checks and
migration is deployed. Render auto-deploy stays **off**, and the service branch is `production`.

Migrations must be forward-only and compatible with the previous release. The old code keeps
running until the new deploy is live.

## Release

1. CI is green on `main`.
2. Open a PR `main → production`: `gh pr create --base production --head main`.
3. The PR runs the full tests. Merge it with **Create a merge commit**. GitHub's rebase and
   squash options rewrite commits, which makes `production` diverge from `main`.
4. The push to `production` runs `deploy.yml`. Watch it with `gh run watch`.

## Hotfix

1. `git switch -c hotfix/<name> origin/production`, fix it, then open a PR into `production`.
2. Merge it. `deploy.yml` deploys it.
3. Bring the fix back with a PR `production → main`.

## Rollback

Code: dispatch `deploy.yml` on `production` after resetting `production` to the previous good
commit (needs owner authorization), or redeploy that commit from the Render dashboard.
Migrations are not rolled back. Write a forward fix instead.

## Dry runs

`gh workflow run deploy.yml --ref main -f dry_run=true` runs the checks, validates the migrate
inputs without connecting, and prints the commit it would deploy. Add
`-f force_check_failure=true` to see the checks fail, with migrate and deploy skipped. Any
dispatch that is not on `production` is a dry run, whatever the inputs say.

## Secrets and variables (repository level)

| Name | Kind | Source |
| --- | --- | --- |
| `SUPABASE_PROJECT_REF` | secret | Supabase project settings |
| `SUPABASE_POOLER_HOST` | secret | `aws-<n>-<region>.pooler.supabase.com` |
| `SUPABASE_POOLER_PORT` | secret, optional | session mode default 5432 |
| `SUPABASE_MIGRATOR_PASSWORD` | secret | `.local/supabase-roles.json` → `migrator.password` |
| `SUPABASE_CA_CERT_PEM` | secret | the downloaded Supabase root CA (PEM text) |
| `RENDER_DEPLOY_HOOK_URL` | secret | Render → service → Settings → Deploy Hook |
| `RENDER_API_KEY` | secret, optional | lets the deploy job wait for `live`; without it the job only triggers |
| `RENDER_SERVICE_ID` | variable, optional | `srv-…`, used with `RENDER_API_KEY` |
| `PRODUCTION_URL` | variable, optional | `https://<service>.onrender.com`, checked at `/healthz` after a deploy |

Set values with `gh secret set NAME < file` or `gh variable set NAME --body …`. Never put a
value on the command line or in chat.

## Local guard

`.githooks/pre-push` (enabled by `scripts/install-git-hooks.sh`) refuses pushes to
`refs/heads/production`. The owner-authorized exception is
`ALLOW_PRODUCTION_PUSH=1 git push …`, used once to create the branch.
