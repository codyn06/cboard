# Issue tracker: GitHub

Issues and specs live as GitHub issues. Use the `gh` CLI, which finds the repository from the clone.
"Publish to the issue tracker" means create an issue; "fetch the ticket" means read one with its comments:

`gh issue view <number> --json number,title,body,labels,comments`

- **PRs as a request surface: no.** `/triage` reads this flag; set it to `yes` to triage external PRs like
  issues.
- Issues and PRs share one number space. If `gh pr view 42` finds nothing, use `gh issue view 42`.
- **Sub-issue:** `gh issue edit <parent> --add-sub-issue <child>` (`gh` 2.94+). Otherwise put
  `Part of #<parent>` at the top of the child's body.
- **Blocked by:** `gh api --method POST repos/<owner>/<repo>/issues/<child>/dependencies/blocked_by -F issue_id=<id>`,
  where `<id>` is the blocker's database id (`gh api repos/<owner>/<repo>/issues/<n> --jq .id`), not its number.
  Otherwise put `Blocked by: #<n>` at the top of the child's body.

## Wayfinding

Used by `/wayfinder`.

- **Map:** one issue labelled `wayfinder:map`, with Notes, Decisions so far and Fog in its body.
- **Ticket:** a sub-issue of the map labelled `wayfinder:research`, `wayfinder:prototype`,
  `wayfinder:grilling` or `wayfinder:task`.
- **Next ticket:** the first open child, in map order, with no assignee and no open blocker
  (`issue_dependencies_summary.blocked_by`).
- **Claim:** `gh issue edit <n> --add-assignee @me`, before any other write.
- **Resolve:** comment the answer, close the issue, then add a one-line summary and link to the map's
  Decisions so far.
