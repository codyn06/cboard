# Using cboard

How to use a cboard project from your own repository and from Claude Code or another agent.
Contributors to cboard itself: see [development.md](../development.md). Operators: see
[the hosting runbook](../runbooks/hosting.md). The command-line package is described in
[packages/code-context/README.md](../../packages/code-context/README.md).

## Quick start

Install Node 20 or newer. From the root of any Git repository, follow these steps.

1. Run `npx @codyn06/cboard connect`. Open the printed device-login link, sign in, confirm the
   displayed code and choose or create a project. The device page lists the scopes as checkboxes
   (`graph:read`, `graph:contribute`, `graph:context`, `board:read`, `board:write`), all checked
   by default for members; viewers are offered only the read scopes. Uncheck any you do not want
   the agent to have. The CLI saves its token to `.cboard/token`.
2. Run `npx @codyn06/cboard check` to confirm that the token is accepted and the project is visible.
3. Run `npx @codyn06/cboard sync` to send committed code to the graph. Commit the source you want
   included first. For a research-only project, continue without code sync.
4. Open Claude Code in the repository and approve the `cboard` MCP server and its headers helper.
   Check `/mcp`, then ask the agent to query the project graph before it works.

`connect` installs the project configuration, local kit and agent guidance. Rerunning it updates
the kit. The token stays in an ignored file. The hosted service may take up to a minute to wake.

### Manual token setup

For unattended setup, create a token with **Agent tokens** in the web app and note the project ID.
Run `npx @codyn06/cboard connect --project <id> --no-login`, save the token to `.cboard/token`, then
run `npx @codyn06/cboard check`. An existing usable token also lets you connect with `--project <id>`.

## The token

Create a token with the **Agent tokens** button in the project header. A project member picks the
scopes: `graph:read`, `graph:contribute` and `graph:context` for the graph (code sync needs
`graph:read` and `graph:context`), and `board:read` and `board:write` for the whiteboards.
`board:read` lets the agent list, read and render boards; `board:write` lets it create AI boards
and edit them. No scope lets an agent change the human board or elements a person created. Viewers
are read-only: they can only create a token with `graph:read` and `board:read`. A token lasts
at most 90 days; the owner creates a new one when it expires or is revoked. Save it to the token
file named in `.cboard.json` (default `.cboard/token`) or export `CBOARD_PAT`. The repository's token
file takes precedence over `CBOARD_PAT`. Never commit a token. It is sent only to the default cboard
server or to a server you list in `CBOARD_TRUSTED_SERVERS`.

### Connecting without a token (OAuth)

The hosted service also accepts MCP clients that sign in with OAuth, so a client needs only the
`/mcp` URL. In Claude Code:

```sh
claude mcp add --transport http cboard https://cboard-fij7.onrender.com/mcp
```

Then run `/mcp`, pick `cboard` and choose **Authenticate**. The browser opens the cboard consent
page, where you pick one project and the scopes. It offers the same five scopes as a token
(`graph:read` is always included), with the same rules: viewers get read-only scopes, and your
rights are the smaller of what you grant there and your role in the project. A connection lasts
90 days. Connected apps and their scopes are listed beside **Agent tokens**, where you can revoke
them. The session hooks and `cboard sync` still use
the token file; OAuth only replaces the token for the MCP client. For other agents, use the
project URL `/mcp/p/<project-id>` instead: see [Connect any agent](#connect-any-agent).

## Fill the graph

After `connect` and `sync`, three optional commands make a new project useful straight away. Each can
be rerun: an unchanged rerun sends nothing.

- `npx @codyn06/cboard connect --goal "<one line>"` creates one `requirement` node for the project's
  purpose (a different text revises it). Agents link their first decisions to it with `answers`.
  Rerunning `connect` without `--goal` leaves the goal alone.
- `npx @codyn06/cboard issues sync` mirrors the repository's GitHub issues (not pull requests) as
  `open_issue` nodes. It reads through the `gh` login, or `GITHUB_TOKEN`. Run `sync` first, because the
  issues link to the repository node. `--state open` or `--limit N` mirrors a partial list and does not
  mark issues it did not see as closed; run a full `--state all` pass to catch up.
- `npx @codyn06/cboard docs sync` imports `README.md`, `docs/**/*.md` and ADR folders (`docs/adr`,
  `adr`, `docs/decisions`) as `source`, `excerpt`, `decision` and `plan` nodes, with no AI involved.
  Run `sync` first: docs link to the repository node that `sync` creates, and docs sync stops with an
  error when it is missing.
  Set `"docs": {"include": [...], "exclude": [...]}` in `.cboard.json` to change the paths.

## Research-only project (no repository)

Use this when you want to collect sources and findings, not code.

1. Create the project in the web app.
2. Make a plain folder and open a terminal in it. Do not run `git init`: a folder with no `.git` at or
   above it is research-only.
3. Run `npx @codyn06/cboard connect --goal "<your research question>"` and sign in.
4. Run `npx @codyn06/cboard check`. It adds "research-only mode" to its output.
5. Open Claude Code in the folder and approve the `cboard` MCP server.

The goal becomes a `question` node (status open), not a `requirement`. The `AGENTS.md` block and the
session brief say that code sync and docs sync are not used, so you never run `sync` or `docs sync`.

The agent records `source` nodes (a link each) and `excerpt` nodes for the passages it quotes. It
records `claim` and `hypothesis` nodes that support or contradict each other or answer your question,
and `idea` nodes for loose leads. When findings settle, it writes a document page that cites those nodes.

## Daily use

At the start of each session the brief shows the current status node, recent activity, the project
goal and a graph health line. Read the status node first. Ask the agent to record decisions and a
status update before it ends the session.

Nodes sit in layers:

- Research: `question`, `source`, `excerpt`, `claim`, `hypothesis`, `idea`.
- Planning: `requirement`, `acceptance_criterion`, `decision`, `plan`, `milestone`, `task`, `risk`,
  `open_issue`.
- Handoff: `status_update`, `handoff_note`.
- Code: files and symbols from `sync`.
- Documents: pages written for people.

Statuses are short words per type. For example, a `question` is `open` or `answered`, a `claim` is
`recorded`, `disputed` or `retracted`, a `hypothesis` is `open`, `supported` or `refuted`, and a
`task` is `todo`, `doing` or `done`. The agent revises a node when its status changes. Ask it to run
`graph_guide` for the full list.

When to rerun the sync commands (each is safe to repeat):

- `npx @codyn06/cboard sync` after you commit code changes you want in the graph.
- `npx @codyn06/cboard docs sync` after you commit changes to Markdown files (run `sync` at least
  once before, because docs link to its repository node). It reads committed
  files only, so uncommitted edits do not appear. It links a Markdown link between two files as a
  `mentions` edge, and a `#N` issue reference as a `mentions` edge to that issue.
- `npx @codyn06/cboard issues sync` after issues change on GitHub. Closed issues become `wontfix`,
  `moot` or `resolved`, depending on their labels and close reason.

Common errors:

- Token expired or rejected: rerun `npx @codyn06/cboard connect` (see Renewing tokens).
- First call is slow: the hosted service wakes up on demand and can take up to a minute. Retry.
- Read-only token: the agent can read but its contributions are refused. Create a new token with
  `graph:contribute` (viewers cannot, ask a member).

## Journal

Each project has a human journal and an AI journal, like a lab notebook.

- **People:** open **Journal** in the app navigation to note what you did (`did`), what you want to do (`plan`), ideas and other notes. Tick a plan when it is done.
- **Agents:** read both journals with `list_journal_entries`, and write their own entries with `add_journal_entry` and `update_journal_entry`.
- **Access:** only project members see journals, even on public projects.

## Reading results in the web app

Open the project in the web app. The graph view shows nodes and relations, and you can select a node
to read its text and where it came from. The documents view lists the pages agents wrote, with
numbered citations back to the nodes. Press Ctrl+/ (or Cmd+/) to open the command palette and jump
to a view, document or node by name.

## Claude Code first run

The first time Claude Code opens a connected repository it asks you to approve the project's
`cboard` MCP server and its `headersHelper` (the script that reads your token). Approve both and
run `/mcp` to confirm that `cboard` is connected. Reconnect or restart Claude Code if the server
remains pending approval. A reference named `platform` appears separately as `cboard-ref-platform`.
After connection, ask Claude Code to call `list_projects` and `query_graph` for the project in
`.cboard.json`. The hosted service sleeps when idle, so the first call can take up to a minute.

## Inviting teammates

Open **Share project** in the web app and invite a teammate by email. No email is sent: share the
project URL with them yourself. They sign in with GitHub or Google using the invited address.
Viewers can read boards, the graph and generated documents but cannot change anything; members
can also create tokens for agents. Public projects are readable without signing in. Removing a
member takes effect on their next request.

On a public project, people without membership see only the graph nodes marked **public**.
Hand-written nodes start as members-only; an editor, admin or owner marks a node public from its
details panel, and an agent can ask for it with `public: true` in `submit_contribution`. Code
nodes are never public.

## Settings

Open **Settings** at the bottom of the sidebar (or from the command palette).

- **Theme:** Light, Dark or Match system. The choice is saved in this browser only.
- **Display name:** the name other members see. Signed-in people only.
- **This project:** the owner or an admin can rename it. The owner can switch it between private
  and public; making it public asks for confirmation, and outsiders still see only nodes marked
  public. Archive, restore and permanent delete stay owner-only. Links open **Share project** and
  **Agent tokens**. An archived project's name and visibility are locked until it is restored.

## Renewing tokens

When a token expires or is revoked, the server rejects it and `cboard check` fails. Run
`npx @codyn06/cboard connect` without `--project` to log in again. For manual setup, create a new
token with **Agent tokens**, overwrite `.cboard/token` (or update `CBOARD_PAT`) and run
`npx @codyn06/cboard check`.

To renew a token that still works (for example when the session brief warns that it expires
soon), run `npx @codyn06/cboard@latest connect --renew`. Plain `connect` keeps a usable token and
says which one it used (the token file, `$CBOARD_PAT` or a custom token variable). `--renew` logs in
through the browser anyway, checks that the server accepts the new token for the same project, and
only then replaces the token file; on any failure the old token stays. It cannot be combined with
`--project` or `--no-login`. The token file beats `$CBOARD_PAT`, but a custom token variable (`tokenEnv`
in `.cboard.json`) beats the file: update or unset it. Then run `npx @codyn06/cboard check`.

Rerunning `connect` keeps SessionStart hooks that already run `connect-check`/`graph-up` and
`brief`/`graph-brief`, and keeps `node scripts/graph-up.js --headers` while `scripts/graph-up.js`
exists, so a repository that replaced the kit hooks is left as it is.

## Troubleshooting

- Run `npx @codyn06/cboard check`: it tells you whether the token is accepted and the project is visible.
- Tools missing in Claude Code: run `/mcp`, approve the server if asked and reconnect or restart.
- Slow first response: the hosted service may be waking up; wait up to a minute and retry.
- Token rejected: see Renewing tokens above, and check that the token file path in `.cboard.json`
  is the one you saved to.
- Rerun `connect` after upgrading the package to refresh the generated kit.
- Project unavailable with `--project` on the current source version means the token cannot see it.
  Ask its owner for membership or rerun without `--project` and choose an accessible project.
  npm 0.3.0 needs an explicit `check` after changing the project ID. Its connect command
  does not yet reject inaccessible project IDs, as recorded in [#156](https://github.com/codyn06/cboard/issues/156).

## Reading other projects

A repository can read other cboard projects (a shared platform, a docs project) without being able
to write to them. Ask the owner of the other project to add you as a member (the server lets an
agent read a project only when the token's owner is a member), create a `graph:read` token there
with **Agent tokens**, then connect it as a reference:

```sh
npx @codyn06/cboard connect --reference <other-project-uuid> --name platform
# repeat the pair for more: --reference <uuid> --name docs
# save the read-only token to .cboard/ref-platform.token
```

This records `references: [{ "name", "projectId", "tokenFile" }]` in `.cboard.json` (default token
file `.cboard/ref-<name>.token`, added to `.gitignore`), adds an MCP server `cboard-ref-<name>`
whose header helper sends that reference's own token (never the main token or `$CBOARD_PAT`), and
adds read-only rules to the `AGENTS.md` block and the `cboard-graph` skill. Agents query the
reference with the `cboard-ref-<name>` tools and never contribute there. `connect` enables the
reference server in Claude Code's project settings, and Claude Code may ask you to approve it.
The writable project remains the `cboard` server. Rerunning is idempotent;
`--remove-reference <name>` removes the config and the MCP entry and leaves the token file.

`cboard check` and the session check test each reference: a missing token, "not visible to this token:
the project owner must add you as a member", and a token that can write (it warns to use a
`graph:read` token). The session brief lists each reference with its project title and read-only
state.

## Connect another repository

Any repository can use a cboard project the way this one does (MCP registration, session
hooks that show the graph brief, graph-first agent guidance, code sync). Create the
project in the web app, then run this in the target repository (no cboard checkout needed):

```sh
npx @codyn06/cboard connect
# for a custom server, add --server <https-origin>
# options: --repo <path> --no-hooks --no-agents --no-skill --no-login --renew --strict
# other agents: --client gemini|agy|codex|cursor|vscode (repeatable; --codex = --client codex)
```

`--project` requires a usable token in the repository's token file (normally `.cboard/token`)
or `$CBOARD_PAT`. If the token is missing or rejected by the server, the command fails without
opening a browser. Omit `--project` to log in in the browser and choose a project there, or pass
`--no-login` to write the configuration only before saving a token.

Or install the command once (`npm i -g @codyn06/cboard`) and use `cboard connect --project <project-uuid>`,
`cboard sync` and `cboard check` directly. From a cboard checkout (development) the old form still
works: `node <cboard-checkout>/scripts/cboard-connect.js --project <project-uuid>`.

The server defaults to the hosted service; it is named in one place
(`scripts/cboard-kit/config.js`). The command:

- writes `.cboard.json` (`server`, `projectId`, `tokenFile`, `tokenEnv`; no secrets), keeping
  other keys. `CBOARD_GRAPH_URL` and `CBOARD_PROJECT_ID` override it at run time. The token is the
  `tokenEnv` variable when that is not `CBOARD_PAT`, else the repo `tokenFile`, else `$CBOARD_PAT`;
- copies the dependency-free kit into `.cboard/` (generated files, do not edit; rerun to update);
- sets only `mcpServers.cboard` in `.mcp.json` and adds `cboard` plus two SessionStart hooks
  (connection check and brief) to `.claude/settings.json`; other servers, hooks and keys are
  untouched. If you edited the cboard entry yourself, `url` and `headersHelper` are kept (and
  reported) unless they look generated or you pass `--server` (for `url`);
- inserts a `<!-- cboard:start -->` block in `AGENTS.md`: short rules for any agent (orient with
  ranked `query_graph`; link every new node with a specific relation such as `answers`,
  `implements`, `tests`, `supports`; supersede the previous status node; real commit SHAs; read the
  `warnings` of `submit_contribution`; `graph_guide`, `graph_health` and the `/mcp__cboard__orient` and
  `/mcp__cboard__record` prompts) plus how to sync. Text outside the markers is never touched. Other
  agents (Codex, Cursor) rely on this block;
- installs the Claude Code skill `cboard-graph` at `.claude/skills/cboard-graph/SKILL.md`: the
  orient, contribute, check-warnings, health-check workflow with a relation cheat-sheet and worked
  `submit_contribution` examples. It carries a generated-file note with a content hash. Reruns
  refresh a copy that is still unmodified; a copy you edited is kept and reported. `--no-skill`
  skips it;
- writes a marked `# cboard:start` ... `# cboard:end` block to `.gitattributes` that keeps the
  generated files (`.cboard/**`, `.cboard.json`, `.mcp.json`, the skill) on LF, so Windows
  `core.autocrlf` does not warn on `git add`. Lines outside the markers are never touched;
- adds the token file to `.gitignore` and warns (exit 1 with `--strict`) if Git tracks it. It
  never prints the token.

`.cboard.json` is tracked, so it cannot send your token just anywhere: `tokenFile` must be a
relative path inside the repository, `tokenEnv` must look like `CBOARD_*`, and a server other
than the default hosted one is refused unless you trust it outside the repository by exporting
`CBOARD_TRUSTED_SERVERS=<origin>[,<origin>]` (or `CBOARD_GRAPH_URL`). Non-local servers must use
https. Note that `CBOARD_GRAPH_URL` is global: exporting it for local cboard development
repoints the `.mcp.json` URL of every connected repository.

The SessionStart brief ends its header with a one-line graph health summary when the server's
`graph_health` tool reports gaps, for example `graph health: 12 unlinked knowledge nodes, 3 open
items unchanged 7+ days; run graph_health for examples`. It is silent when nothing needs attention,
when the server is too old to have the tool, and on any failure (short timeout; the hook never fails).

Rerunning updates the kit (the new package version is recorded in `.cboard/package.json`) and
changes nothing else when nothing changed. If a `CLAUDE.md` exists without an `@AGENTS.md` import,
connect prints a one-line suggestion; it never edits `CLAUDE.md`. Browser login saves the token
automatically. Manual tokens use the same file (see [The token](#the-token)).
Code nodes sync with the same package, which reads `.cboard.json` and the repo token file itself:

```sh
npx @codyn06/cboard sync
```

Against a local development graph add the address: `npx @codyn06/cboard sync --server
http://127.0.0.1:5394` (the token comes from `.local/cboard.pat`). This repository's `.cboard.json`
names `.local/cboard-hosted.pat`, so the plain command syncs to the hosted graph here too.

## Connect any agent

Every agent other than Claude Code connects the same way: one URL per project, signed in with
OAuth in the browser. No token file, no environment variable, no header.

```text
https://cboard-fij7.onrender.com/mcp/p/<project-id>
```

Run this in the repository to register the agents you use:

```sh
npx @codyn06/cboard connect --client gemini --client codex
# values: gemini, agy, codex, cursor, vscode (repeat --client for several)
```

`connect` edits the agent configuration for you, including the global files in your home folder,
and writes no token into any of them. At the end it checks each registration and prints one line
per agent: `registered, signed in`, `registered, sign in: <step>` or `not registered: <reason>`.

| Agent | What `connect` does | Your step |
| --- | --- | --- |
| Gemini CLI | Writes `.gemini/settings.json` (also makes Gemini read `AGENTS.md`) | In the repo run `gemini`, then type `/mcp auth cboard` |
| Codex | Writes `.codex/config.toml` between `# cboard:begin` and `# cboard:end`, adds a marked trust block to `~/.codex/config.toml`, and runs `codex mcp login cboard` | Click the sign-in link; nothing else. Without a terminal, or with `--no-login`, it prints the command |
| Cursor | Writes `.cursor/mcp.json` | Open the MCP list and sign in to cboard |
| VS Code | Writes `.vscode/mcp.json` | Open the MCP list and sign in to cboard |
| Antigravity | Runs `agy mcp add` (or edits `~/.gemini/config/mcp_config.json` when `agy` is not on PATH) | Run `agy`, open MCP Servers, select the server, choose Authenticate |

On first use the agent asks you to sign in: it opens a link or prints one. A project URL does not
answer without a sign-in. Pick the project the URL names and the scopes on the cboard consent page.
These project files hold no secret, so you can commit them and teammates get the same setup. Each
person still signs in once.

Each project has its own URL, so one agent can work in several repositories on different
projects. A sign-in for one project does not reach another; the server answers
`401` on a project the app has not been approved for, and the agent asks you to sign in again.

Codex reads `.codex/config.toml` only in trusted projects, so `connect` trusts the repository in
`~/.codex/config.toml` (a block between `# cboard:begin trust` and `# cboard:end trust`; other content is
never touched). An older global `[mcp_servers.cboard]` entry with `bearer_token_env_var` is no
longer needed; the project entry wins and you can remove it.

Antigravity keeps one global list: `connect` names the entry `cboard`, or `cboard-<repo folder>` when
`cboard` already belongs to another project.

If `.codex/config.toml` already has a `[mcp_servers.cboard]` table outside the cboard markers,
delete it: TOML refuses a table defined twice.

Troubleshooting:

- The first call after the service has been idle can take up to a minute. The written configs
  allow 90 seconds.
- Wrong project: revoke the app under **Connected apps** beside **Agent tokens**, then sign in again.
- Second project from the same app: if the consent page says the app is already approved, choose
  to remove the earlier approvals, then start the sign-in again from the agent and pick the new
  project. Your approvals for other projects stay in cboard, but the app may ask you to sign in
  again for them; pick the same project as before.
- The plain `/mcp` URL follows the app's newest approval, whichever project that was. Use the
  project URL so each repository stays on its own project.
- Session hooks and `cboard sync` still use the token file. OAuth only replaces the token for the
  agent's MCP connection.

This repository is connected the same way (`.cboard.json` also sets `releaseBranch` and
`statusNodeFile`, which enable the release-lag line and a pinned status node in the brief).

