# Hosting, deployment and deployed security (research, 2026-11-06)

Status: research and recommendations. Nothing is provisioned yet. Base commit `c5c0dd8`.
Pricing and limits come mostly from third-party 2026 sources; items marked **[verify]** must be
checked against the vendor's own pricing or docs page before we depend on them.

## 0. Owner decisions so far (2026-11-06)

| Topic | Decision |
| --- | --- |
| Audience | Owner + invited testers (no public sign-up) |
| Cost | Free tiers for now |
| Server host | Render free web service; **may swap later**, so stay host-portable |
| Login | Supabase Auth: GitHub, Google, email + password, email magic link |
| Access | Invite-only |
| Database | PostgreSQL in the same Supabase project as auth |
| Agents | Keep PATs **and** add MCP OAuth (Supabase OAuth 2.1 server) |
| First data | Copy the local `cboard` project to hosted |
| Not used | Vercel (cannot run the WebSocket/MCP server; the server serves the web app itself) |

## 1. Target architecture

```
Browser / agents ──HTTPS──▶ Render free web service (one Node process, one origin)
                              ├─ static web app (apps/web/dist)
                              ├─ /v1 API, /ws board sync (WebSocket), /mcp (Streamable HTTP)
                              └─ verifies Supabase Auth JWTs, then issues the cboard session cookie
                                      │ TLS, IPv4, Supavisor pooler
                                      ▼
                           Supabase project: Postgres (cboard_runtime / cboard_migrator roles)
                                             + Auth (users, OAuth 2.1 server for MCP clients)
GitHub Actions: CI on PRs, migrations + deploy hook on `production`, nightly pg_dump backup
```

One origin keeps the existing cookie and CSRF design (`packages/api/src/guard.ts`) unchanged.

## 2. Hosting findings

### Render free web service
- 512 MB RAM and a small CPU share (often quoted as 0.1 vCPU) **[verify]**; spins down after
  15 minutes idle, about a minute to wake; 5 GB/month bandwidth since the April 2026 change, then
  metered. Render says free services are not for production. No card needed.
- WebSockets work, but every spin-down drops board connections; clients reconnect (D-21 resend
  already covers unacknowledged ops).
- Each Render service tracks **one branch**; auto-deploy builds the latest commit of that branch.
  Deploy hooks are secret URLs that deploy the linked branch, optionally a given commit (`ref`).
- Outbound SMTP ports are blocked on free services (irrelevant: Supabase sends auth email).
- Portability: build from a **Dockerfile** and keep all configuration in environment variables,
  so moving to Oracle, Fly, Railway or a paid Render plan is a redeploy, not a rewrite.

### Supabase (free)
- 500 MB database, 2 free projects, ~50k auth users; projects **pause after ~7 days without
  activity** (login and data unreachable until restored) **[verify]**.
- **No automatic backups on free** (daily backups and PITR are Pro). Supabase documents a GitHub
  Actions workflow that dumps roles, schema and data with the CLI.
- Direct host `db.<ref>.supabase.co` is **IPv6-only** on Free; connect through the **Supavisor
  pooler** (IPv4). A custom role logs in as `<role>.<project-ref>` through the shared pooler.
- `pg_trgm` is available. `pg_advisory_xact_lock` (used 10x) is transaction-scoped, so it works
  in either pooler mode; start with **session mode (port 5432)** and small pools.
- Supabase Auth is an OAuth 2.1 / OIDC provider with PKCE and dynamic client registration and has
  a dedicated MCP-authentication guide; Supabase does not host the MCP server (we do).
- Built-in auth email is heavily rate-limited; a free custom SMTP sender (for example Resend)
  is needed for invites, magic links and password resets with more than a couple of testers.

### Code changes the host requires (found in the code)
| Today | Needed |
| --- | --- |
| `apps/server/src/main.ts` listens on `127.0.0.1:CBOARD_API_PORT` | Listen on `0.0.0.0:$PORT` in hosted mode |
| Web served by Vite, proxying `/v1`, `/mcp`, `/ws` (`apps/web/vite.config.*`) | Server serves `apps/web/dist` with SPA fallback, same origin |
| Secure cookie only when the socket is TLS (`secureFor`, `packages/api/src/server.ts`) | Render terminates TLS: set `secureCookies: true` in hosted mode |
| Dev sessions (`packages/api/src/session.ts`, "NOT production authentication") and `/v1/dev/session` | Supabase JWT exchange → existing signed session cookie; dev mint refused in hosted mode |
| `/mcp` uses `localhostHostValidation()` and `localhostOriginValidation()` (`packages/mcp/src/index.ts:133-134`) | Hosted mode validates Host and Origin against the configured public origin instead (it would otherwise refuse every hosted MCP request); keep the localhost check locally |
| Snapshot renderer launches Chromium | `CBOARD_SNAPSHOTS=off` (512 MB RAM, attack surface) |
| Roles created by `scripts/start.js` locally | Same roles created once on Supabase by a setup script |
| No health route for the host | `GET /healthz` (no DB detail in the body) |

## 3. Separating deployment from development

### Branches
- `main` stays the **development** integration branch (feature branches → PR → `main`, as now).
- New long-lived **`production`** branch = what is deployed. The Render service is linked to
  `production` only, so nothing on `main` reaches users by accident.
- Release = a PR `main → production` (fast-forward), opened after CI is green on `main`.
- Hotfix = branch from `production`, PR into `production`, then merge `production` back to `main`.

### Gating deploys
- GitHub does **not enforce** branch protection or rulesets on **private** repos on the Free plan
  (Pro/Team needed; one report says personal Pro still warns) **[verify]**. So the gate must not
  rely on GitHub protection alone:
  1. Turn **Render auto-deploy off**; a GitHub Actions workflow on push to `production` runs
     checks, then migrations, then calls the Render **deploy hook with `ref=<sha>`**. Only a
     commit that passed CI is ever deployed. The hook URL is a GitHub secret.
  2. Local guard: a pre-push hook (or the git-guardrails skill) refuses direct pushes to
     `production`; agents never push it without owner authorization (already policy).
  3. Optional later: GitHub Pro (personal) or making the repo public enables enforced rules.
- GitHub Actions free minutes for private repos are limited (about 2,000/month) **[verify]**;
  run the full browser suite on release PRs, the fast check on every PR.

### Environments
| Env | Code | Database | Auth |
| --- | --- | --- | --- |
| Local | any branch | local Postgres (`npm start`) | dev sessions (unchanged) |
| Staging (optional) | `main` | 2nd free Supabase project | its own Supabase Auth |
| Production | `production` | Supabase project 1 | Supabase Auth |

Staging is free (2 Supabase projects, sleeping Render services cost no hours) and catches
migration mistakes before production; recommended once the first deploy works.

### Migrations
- Run by CI with **migrator** credentials before the deploy hook fires; the running server only
  ever holds **runtime** credentials. Migrations stay forward-only and backward-compatible with
  the previous release (old code keeps running until the new deploy is live).

## 4. Security when deployed

Ordered by risk. "Exists" = already in the code.

### Must have before the first tester
1. **Supabase Data API off.** New `public` tables get default grants to `anon`/`authenticated`/
   `service_role`, which exposes them through PostgREST with the public anon key, even though our
   migrations `REVOKE ALL ... FROM PUBLIC`. Disable the Data API, revoke those default privileges
   (and function `EXECUTE` from `PUBLIC`), and add a CI query that fails if any grant reappears.
   Do **not** blanket-enable RLS without policies: `cboard_runtime` does not own the tables and
   would be locked out.
2. **No dev paths in production.** A hosted-mode startup check refuses to start if
   `CBOARD_API_DEV_MINT_TOKEN` is set, if the database URL is not TLS, or if secure cookies are off.
3. **Secrets.** Only in Render and GitHub secrets: runtime DB URL, session secret (32+ bytes),
   Supabase keys, SMTP key, deploy hook. Migrator credentials only in GitHub (CI), never on
   Render. The Supabase `service_role` key, if used for invites, stays server-side. Document
   rotation for each.
4. **Real authentication.** Verify Supabase JWTs with the project's JWKS (signature, `iss`, `aud`,
   `exp`), map `sub` to a cboard user, then issue the existing HttpOnly, Secure, SameSite cookie.
   Membership is still read from the database on every request (exists).
5. **Invite-only enforced in our database**, not only in Supabase settings: an account without an
   accepted invitation sees nothing. Also disable open sign-up in Supabase and confirm social
   logins respect it **[verify]**.
6. **TLS everywhere.** Render terminates HTTPS; add HSTS; DB connections use TLS with
   certificate verification against Supabase's CA.
7. **Origin checks.** `CBOARD_WEB_ORIGIN=https://<service>.onrender.com`; CSRF/Origin guard
   (exists) and WebSocket origin check (exists); the MCP spec requires Origin validation on
   Streamable HTTP (DNS-rebinding defence): `/mcp` already enforces it for localhost; hosted
   mode must swap in an allow-list of the public origin, not drop the check.
8. **Backups.** Nightly `pg_dump` from GitHub Actions (pg_dump 17) to an encrypted artifact or
   private storage; restore tested once. The job also keeps the Supabase project from pausing
   (unverified: whether Postgres connections count as activity; see
   [the backup runbook](../runbooks/backup.md), #52).

### Should have before inviting more than a few people
9. **Rate limits and size limits** per IP and principal on session exchange, MCP calls,
   contributions and uploads (board-sync rate tuning exists); trust `X-Forwarded-For` only from
   Render's proxy.
10. **Security headers:** CSP (test against Excalidraw's inline styles), `frame-ancestors 'none'`,
    `X-Content-Type-Options`, `Referrer-Policy`.
11. **MCP OAuth done to spec:** publish protected-resource metadata (RFC 9728), require the
    `resource` indicator (RFC 8707), validate token audience = our `/mcp` URL, never pass tokens
    through, require user consent for dynamically registered clients, map OAuth access to the
    same grant scopes as PATs (effective rights = min(grant, user), exists).
12. **PAT management UI:** issue, list, revoke and expire tokens (hashing and revocation exist;
    issuing currently needs owner DB credentials).
13. **Supply chain:** Dependabot, `npm audit` in CI, lockfile installs (`npm ci`), base image pinned
    by digest, a secret scanner such as gitleaks in CI (GitHub secret scanning on private repos is
    paid **[verify]**; the pre-commit warning exists).
14. **Logging:** never log cookies, tokens or Authorization headers (stated in code comments);
    log auth failures and denied writes for review. Render free log retention is short.

### Known residual risks
- Free tiers carry no uptime promise; a pause or spin-down is an outage, not data loss.
- Board content and graph text are untrusted input to agents (already labelled `untrusted` in
  MCP responses); prompt injection remains an agent-side risk.
- Copying the local project brings local user ids; they must be remapped to the owner's real
  Supabase user id, and local dev memberships dropped.

## 5. Proposed order of work

1. Hosted-mode config: bind `0.0.0.0:$PORT`, serve `apps/web/dist`, `/healthz`, secure cookies,
   startup safety checks, Dockerfile. Testable locally with `docker run`.
2. Supabase setup script: roles, migrations through the pooler, Data API off, default-grant
   revokes plus the CI check.
3. Supabase Auth login → session exchange; users table mapping; invite-only enforcement; invite UI.
4. `production` branch, CI workflow (checks → migrate → deploy hook), Render service, first deploy.
5. Nightly backup workflow; restore drill.
6. Copy the local `cboard` project (export, user-id remap, import).
7. PAT UI; then MCP OAuth (protected-resource metadata, audience checks).
8. Rate limits and headers; optional staging environment.

## 6. Open questions for the owner
- Custom domain now, or `*.onrender.com` first? (A domain is the only likely cost.)
- Staging environment from the start, or after the first production deploy?
- Who receives backup files, and where may they be stored (GitHub artifact vs. other storage)?
- Is a paid upgrade acceptable later (GitHub Pro for enforced protection, Render always-on)?

## Sources
- [Render vs Railway vs Fly.io pricing 2026 (DEV)](https://dev.to/pavel-hostim/render-vs-railway-vs-flyio-pricing-compared-2026-2e5p)
- [State of Free Hosting 2026 (SnapDeploy)](https://snapdeploy.dev/state-of-free-hosting)
- [Fly.io free tier and alternatives 2026 (ExpressTech)](https://expresstech.io/7-fly-io-alternatives-in-2026-real-pricing-after-the-free-tier-died/)
- [Render free tier 2026 (agentdeals)](https://agentdeals.dev/vendor/render)
- [Is Render free? (Justin McKelvey)](https://justinmckelvey.com/blog/is-render-free)
- [Render: deploying a specific commit](https://render.com/docs/deploying-a-commit) · [Render deploys](https://render.com/docs/deploys)
- [Supabase pricing 2026 guide (Jetadmin)](https://www.jetadmin.io/blog/supabase-pricing-2026-guide-to-plans-limits-and-real-world-costs/)
- [Supabase: securing your API](https://supabase.com/docs/guides/api/securing-your-api) · [Hardening the Data API](https://supabase.com/docs/guides/database/hardening-data-api)
- [Supabase: automated backups with GitHub Actions](https://supabase.com/docs/guides/deployment/ci/backups)
- [Supabase: connecting to Postgres](https://supabase.com/docs/guides/database/connecting/connecting-to-postgres) · [PgBouncer and IPv4 deprecation](https://supabase.com/changelog/17817-pgbouncer-and-ipv4-deprecation)
- [Supabase OAuth 2.1 server](https://supabase.com/docs/guides/auth/oauth-server) · [MCP authentication](https://supabase.com/docs/guides/auth/oauth-server/mcp-authentication) · [changelog](https://supabase.com/changelog/38022-oauth-2-1-server-capabilities-for-supabase-auth)
- [Clerk pricing 2026 (SuperTokens)](https://supertokens.com/blog/clerk-pricing-the-complete-guide) · [Clerk 50k free MAU](https://saasprices.net/blog/clerk-free-plan-changes)
- [Oracle Always Free resources](https://docs.oracle.com/en-us/iaas/Content/FreeTier/resourceref.htm) · [Oracle halves free A1 (Linuxiac)](https://linuxiac.com/?p=214114)
- [Neon free plan limits](https://neon.com/faqs/free-plan-limits-and-quotas)
- [GitHub rulesets availability](https://docs.github.com/en/enterprise-server@3.17/repositories/configuring-branches-and-merges-in-your-repository/managing-rulesets/available-rules-for-rulesets) · [community: private repo protection](https://github.com/orgs/community/discussions/174419)
- [MCP server security best practices 2026 (DEV)](https://dev.to/royce_fabbd83cb268312e928/mcp-server-security-best-practices-2026-4oel) · [MCP authentication guide (Obot)](https://obot.ai/?p=1656)
