# Publish gate for public projects (#192) and #193 scope

Date: 2026-11-22. Owner decisions, recorded during hands-free session 3.

## #192: hand-written nodes are opt-in public

- On a public project, a hand-written (non-repository) graph node is shown to anonymous readers and
  to agents without membership only when it is marked public. Members see every node.
- Editors, admins and the owner mark or unmark a node in the web app. An agent may ask for public in
  `submit_contribution` (`public: true` on a node or revision); it is honored when the token's user
  is an editor or above, and otherwise returns the warning `PUBLIC_NOT_ALLOWED`.
- The mark is stored beside the graph, not as a node revision, so humans still never write graph
  content (D-17).
- Repository-derived and Project context nodes can never be marked public.
- Migration: every hand-written node on a project that was public when the rule shipped is marked
  public, so existing public projects look the same. New nodes default to members-only.
- Code sync keeps its bounded source excerpts in symbol bodies. They are repository-derived and
  members-only, as before. The canary test for "no source text in the sync payload" stays an
  expected failure that records this choice.

Options not taken: dropping source excerpts from code sync; keeping hand-written notes public by
default; leaving both gaps documented as accepted.

## #193: scope kept

- `list_projects` with an agent token shows only the token's project. Public projects stay
  readable by id.
- A tokenless `tools/list` keeps listing protected tools, so clients learn to authenticate from the
  401 and its `WWW-Authenticate` challenge.

## #138: admin rule confirmed

Admins change only editor and viewer roles; only the owner makes or removes admins.
