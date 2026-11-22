# Glossary

**Board (whiteboard).** A project canvas with a `surface` of `human` or `ai` (D-19). Docs say
"board"; the database tables are named `whiteboards`, `whiteboard_elements`, `whiteboard_seq`,
`whiteboard_files` and `whiteboard_element_log` (migration 007), because migration 001 already
owns the legacy Phase-0 `boards` tables (deferred custom board, not the product board).

**Human board.** A board with `surface = human`. Agents never write it, at any layer.

**AI board.** A board with `surface = ai`. Agents may create it and write their own elements
on it (D-20); `source_board_ids` optionally names human boards it derives from (D-22).

## Project lifecycle

**Active project.** A project that can be read and written according to each principal's rights.

**Archived project.** A project its owner has archived: hidden from the main project list and from
anonymous readers, read-only for every principal, data kept, and restorable by the owner.
_Avoid_: closed, disabled, soft-deleted project.

**Project deletion.** The owner's permanent, immediate removal of an archived project and all of its
data. Only a minimal lifecycle record (who, when, which project) remains.
_Avoid_: purge, hard delete.

**Project rename.** Changing a project's display name. The owner or an admin does it on an active
project; the project id, links and tokens stay the same.
_Avoid_: retitle, move.

**Theme.** The colour scheme of the web app on one device: light, dark or match system (follows the
operating system). It is not stored on the server and does not change board or graph content.
_Avoid_: skin, appearance mode.

## Publishing

**Public node.** A hand-written graph node marked public on a public project. Anonymous readers and
agents without membership see only public nodes; members see all nodes. Repository-derived nodes are
never public. _Avoid_: published node, shared node.

## Journal

**Journal.** A project's dated research log, kept outside the graph. Each project has a human
journal and an AI journal. _Avoid_: diary, notes (as a feature name).

**Human journal.** The journal people write in the web app. Agents read it and never write it.

**AI journal.** The journal agents write through MCP. People read it and never edit it.

**Journal entry.** One dated entry: title, Markdown body, kind (`did`, `plan`, `idea`, `note`),
tags and author. A `plan` entry can be marked done.

## Documents

**Document.** A named, ordered set of document pages written for people to read (for example the
PRD, Research, Plan and Handoff documents). It is a reading layer over the graph, not a source of
knowledge.
_Avoid_: view (the older generated listing), report.

**Document page.** One page of a document: agent-written prose that cites graph nodes. Pages live
in the graph's documents layer; humans read them and agents write them.
_Avoid_: doc node, section (a section is a heading inside a page).

**Citation.** A reference from a sentence or paragraph in a document page to the knowledge node it
rests on. Citations point only at knowledge nodes, never at other pages.
_Avoid_: footnote (the rendering), link.

**Stale page.** A document page with at least one cited node that changed after the page was
written.
_Avoid_: outdated, expired.
