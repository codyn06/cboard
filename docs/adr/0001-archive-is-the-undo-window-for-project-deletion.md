# Archive is the undo window for project deletion

A project can only be deleted after it has been archived, and deletion is then immediate and
permanent. We chose this over a timed grace period (soft delete plus a scheduled purge) because
archive already gives a reversible, read-only state, so a second "pending deletion" state and a purge
job would add machinery without adding safety. Only the project owner may archive, restore or delete,
through the web app; agents never can (as for boards, D-19). Deletion removes rows from append-only
graph and board tables, so it runs as one owner-only database function that suspends the
append-only guards inside its transaction; a minimal lifecycle record (project id, name, actor, time)
is kept outside the project's data. Owner decision 2026-11-12 (#92).
