import { spawnSync } from "node:child_process";
import { existsSync, readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { sync } from "./cli.js";
import { docsSync } from "./docs.js";
import { issuesSync } from "./issues.js";

const HELP = `cboard — client for cboard project graphs

Usage: cboard <command> [flags]

Commands:
  connect   Connect this repository to a cboard project (writes .cboard.json, .cboard/, .mcp.json, hooks)
  sync      Sync this repository's code layer to the cboard graph
  issues    Mirror this repository's GitHub issues into the graph ("cboard issues sync")
  docs sync Import this repository's Markdown docs into the cboard graph
  check     Check that this repository can reach its cboard graph

Run "cboard <command> --help" for a command's flags.
Options:
  --help, -h      Show this help
  --version, -v   Show the version
`;

const CONNECT_HELP = `Usage: cboard connect [--project <uuid>] [--server <https url>] [--repo <path>]
                      [--no-hooks] [--no-agents] [--no-skill] [--no-login] [--renew] [--strict] [--client <name>]... [--codex]
                      [--goal "<one line>"] [--reference <projectId> --name <name>]...
                      [--remove-reference <name>]...

Without a usable token (none saved, or the server rejects it) connect logs in through your browser: it
prints a URL and a code, you approve and pick the project there, and the token is saved to the repository's
token file (kept out of Git; never printed). --no-login skips that and needs --project and an existing token.
--renew logs in again although the token works, and replaces the token file once the server accepts the new
token for the same project (not with --project or --no-login).

Writes .cboard.json, the committed kit in .cboard/ (hooks and the MCP header helper run it, never npx),
.mcp.json, the SessionStart hooks, an AGENTS.md block, the cboard-graph skill and a .gitattributes
block. Rerun to update the kit. --client <gemini|agy|codex|cursor|vscode> (repeatable) registers that agent with the per-project OAuth URL
<server>/mcp/p/<projectId>; no token goes into its config, the agent signs in in the browser. Codex is also
trusted in ~/.codex/config.toml and signed in automatically (a terminal, no --no-login); agy runs "agy mcp add"
(or edits ~/.gemini/config/mcp_config.json); connect checks the result and prints one line per agent.
--codex is the same as --client codex.
--goal creates (or, with a different text, revises) the project's one goal requirement node and remembers
its id in .cboard.json; it needs a token (graph:read, graph:contribute). Rerunning without --goal leaves it alone.
--reference <projectId> --name <name> (repeatable, in pairs) lets this repository read another project without
writing to it: it records the reference in .cboard.json, adds an MCP server "cboard-ref-<name>" and expects a
graph:read token for that project in .cboard/ref-<name>.token (kept out of Git). The project owner must have
added you as a member. --remove-reference <name> removes it (the token file is left in place).
`;

const SYNC_HELP = `Usage: cboard sync [--repo PATH] [--project UUID] [--server URL] [--token-env NAME] [--state PATH]

Project, server and token come from .cboard.json and the repo token file when the flags are omitted.
`;

const ISSUES_HELP = `Usage: cboard issues sync [--state all|open] [--limit N] [--link-code on|off] [--repo PATH] [--project UUID] [--server URL] [--token-env NAME]

Mirrors the origin repository's GitHub issues (not pull requests) as open_issue nodes linked to the
repository node; run "cboard sync" first. Reads through "gh api", or GITHUB_TOKEN when gh is
unavailable. --state open or --limit mirrors a partial list and keeps issues it did not see.
Closed issues become resolved, wontfix (label wontfix or not_planned) or moot (label duplicate/invalid);
bodies cut at 4000 characters set bodyTruncated.
An existing active open_issue node in the default namespace that is titled "#<number> ..." (or cites that
issue's URL) is taken over, not duplicated: it is revised in place, marked with the issueMirror property, and
kept up to date and linked to code from then on. It gets the GitHub title, body and status (earlier versions
stay in the node history) and keeps its other properties. Two such nodes for one issue, or an issue whose
earlier mirror node is inactive, are skipped with a warning; a node another repository's mirror took over is left alone.
Closed issues also get "implements" edges to the files (in the code snapshot) changed by the merged pull
requests that closed them, at most 50 files and skipping pull requests that changed more; --link-code off
disables this. The pull request lookup costs one request per closed issue changed since the last run,
and reads only the first 5 pull requests GitHub lists as closing the issue. A failed lookup keeps that
issue's existing links. Partial syncs (--state open, --limit) do not retire stale links; the next full
sync does.
`;

const DOCS_HELP = `Usage: cboard docs sync [--repo PATH] [--project UUID] [--server URL] [--token-env NAME]

Imports README.md, docs/**/*.md and ADR folders (docs/adr, adr, docs/decisions) as source,
excerpt, decision and plan nodes linked to the repository node of the code sync (run "cboard sync" first; docs
sync stops with an error when that node is missing). Relative Markdown links between imported files become "mentions" edges, and #N or
github.com issue URLs of this repository link to mirrored issues (run "cboard issues sync" first).
Configure paths with .cboard.json "docs": {"include": [...], "exclude": [...]}.
`;

const CHECK_HELP = `Usage: cboard check

Reports whether the token in this repository is accepted and its configured project is visible, and tests each
reference project (token present, project visible, token read-only).
Exits 1 when it is not connected.
`;

const packageFile = new URL("../package.json", import.meta.url);

function version(): string {
  return (JSON.parse(readFileSync(packageFile, "utf8")) as { version: string }).version;
}

/** The kit lives at ../kit in the installed package (copied by scripts/build-kit.js) and under scripts/ in a checkout. */
function kitFile(name: string): string {
  for (const base of ["../kit/", "../../../scripts/"]) {
    const file = fileURLToPath(new URL(base + name, import.meta.url));
    if (existsSync(file)) return file;
  }
  throw new Error(`the connect kit is missing (${name}); reinstall @codyn06/cboard`);
}

function run(script: string, args: string[]): number {
  const result = spawnSync(process.execPath, [script, ...args], { stdio: "inherit" });
  return result.status ?? 1;
}

/** @returns the process exit code */
export async function main(argv: string[]): Promise<number> {
  const [command, ...rest] = argv;
  const wantsHelp = rest.includes("--help") || rest.includes("-h");
  switch (command) {
    case "--version":
    case "-v":
      console.log(version());
      return 0;
    case "--help":
    case "-h":
    case "help":
      console.log(HELP);
      return 0;
    case "connect":
      if (wantsHelp) {
        console.log(CONNECT_HELP);
        return 0;
      }
      return run(kitFile("cboard-connect.js"), rest);
    case "check":
      if (wantsHelp) {
        console.log(CHECK_HELP);
        return 0;
      }
      return run(kitFile("cboard-kit/connect-check.js"), rest);
    case "sync":
      if (wantsHelp) {
        console.log(SYNC_HELP);
        return 0;
      }
      try {
        await sync(rest);
        return 0;
      } catch (error) {
        console.error(error instanceof Error ? error.message : "Context sync failed");
        return 1;
      }
    case "issues":
      if (wantsHelp || rest[0] !== "sync") {
        console.log(ISSUES_HELP);
        return wantsHelp ? 0 : 2;
      }
      try {
        await issuesSync(rest.slice(1));
        return 0;
      } catch (error) {
        console.error(error instanceof Error ? error.message : "Issues sync failed");
        return 1;
      }
    case "docs":
      if (wantsHelp || rest[0] !== "sync") {
        console.log(DOCS_HELP);
        return wantsHelp ? 0 : 2;
      }
      try {
        await docsSync(rest.slice(1));
        return 0;
      } catch (error) {
        console.error(error instanceof Error ? error.message : "Docs sync failed");
        return 1;
      }
    default:
      if (command) console.error(`cboard: unknown command "${command}"\n`);
      console.error(HELP);
      return 2;
  }
}
