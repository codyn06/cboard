# Triage labels

Label names match the triage roles that skills use.

| Label | Meaning |
| --- | --- |
| `needs-triage` | A maintainer needs to evaluate this issue |
| `needs-info` | Waiting on the reporter for more information |
| `ready-for-agent` | Fully specified; an agent can do it alone |
| `ready-for-human` | A person has to do it |
| `wontfix` | Will not be actioned |
| `in-progress` | Someone is working on it; set it on start |
| `in-review` | A pull request is open and ready for review |

Agents skip issues labelled `in-progress` or `in-review`. Both labels come off when the issue closes.
