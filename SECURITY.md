# Security Policy

## Supported versions

Security fixes are released on the latest `main` branch and the most recent desktop / CLI release tag of **cboard**.

## Reporting a vulnerability

Please **do not** open a public GitHub issue for security vulnerabilities.

Instead, report vulnerabilities privately through [GitHub Security Advisories](https://github.com/codyn06/cboard/security/advisories/new). Include:

- A description of the issue and potential impact
- Steps to reproduce or a minimal proof of concept
- Any affected versions, platforms, or components (`cboard-desktop`, `cboard-server`, `cboard-cli`, `cboard-relay`, `apps/web`, or `packages/code-context`)

## Local security model

- **Local-first by default:** cboard binds to loopback (`127.0.0.1`) and stores user data in a local SQLite database without cloud accounts.
- **DNS-rebinding and cross-origin protection:** Browser API mutations validate `Host`, `Origin`/`Sec-Fetch-Site`, HttpOnly `SameSite=Strict` cookies, and CSRF headers (`x-cboard-csrf`). The unauthenticated `/mcp` endpoint enforces loopback `Host` and `Origin` validation to block malicious browser tabs from calling local MCP tools.
- **Active-project scoping:** Local MCP clients on `/mcp` can only access the single project currently open in the cboard UI (or pinned via `cboard serve --project`).
