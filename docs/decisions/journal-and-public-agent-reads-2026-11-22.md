# Journal and public agent reads (owner decisions, 2026-11-22)

The owner made these decisions on 2026-11-22, answering the questions for the second hands-free session. The product definition carries the rules (section 5A, section 8 rules 7 and 8, section 11 item 4).

## Journal

- **Store:** each project gets its own journal store with two journals, human and AI. The pattern is the same as human and AI boards. The journals are not graph nodes, because humans never write the graph (D-17).
- **Entry:** date, author, title, Markdown body, a kind (`did`, `plan`, `idea` or `note`) and optional tags. A `plan` entry can be marked done.
- **Access:** project members and their agents read both journals. Journals stay hidden on public projects. Only the author edits or removes an entry. Agents never touch human entries, and people never edit AI entries.
- **UI:** a new Journal view in the app navigation, with Human and AI tabs, a newest-first timeline, a kind filter and a composer for people.
- **Alternative not chosen:** storing AI entries as graph nodes.

## Public reads by agents (#193)

- An agent without membership reads a public project with the anonymous reader's rights.
- Tokenless reads are limited to 60 requests per minute per IP.
- Alternatives not chosen: 20 per minute; reusing the existing limits.
