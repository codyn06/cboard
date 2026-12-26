# Glossary

## Scene

**Scene.** The content of a project that people and agents edit together: notebooks, canvases,
documents, PDF annotations and design frames. Each project has one, separate from the graph. It has no
human-only or agent-only parts.
_Avoid_: workspace, shared board.

**Scene node.** One item in the scene, such as a notebook, a text block, a canvas or a frame. An agent
may change or delete a scene node a person made.
_Avoid_: graph node (that is knowledge, which only agents write).

## Boards

**Board (whiteboard).** An older Excalidraw canvas with a `surface` of `human` or `ai` (D-19). No
client shows boards since 0.4.0: the scene holds a copy, and agents still reach the originals through
MCP. New canvases belong to the scene. Docs say "board"; the database tables are named
`whiteboards`, `whiteboard_elements`, `whiteboard_seq`, `whiteboard_files` and
`whiteboard_element_log`.

**Human board.** A board with `surface = human`. Agents never write it, at any layer. This rule
(INV-2) covers boards, not the scene.

**AI board.** A board with `surface = ai`. Agents may create it and write their own elements
on it (D-20); `source_board_ids` optionally names human boards it derives from (D-22).

## Clients and sync

**Desktop app.** The GPUI app, cboard's only client since 0.4.0. It runs the local server itself and,
by default, keeps it running in the tray when its window is closed.
_Avoid_: web app, web UI, primary client (there is no other).

**Relay.** A small server that passes sync updates between the computers sharing a project. Anyone can
host one.
_Avoid_: hosted server, cloud.

**Invite link.** A `cboard://join` address that lets another computer join a shared project. Everyone who
has it can read and edit the project.

**Hosted mode.** The retired online service (Node, PostgreSQL, Supabase) with accounts, tokens and
sign-in. Code or docs marked "hosted" or "legacy" refer to it.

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

**Theme.** The colour scheme of the desktop app on one device: light, dark or match system (follows the
operating system). It is not stored on the server and does not change board or graph content.
_Avoid_: skin, appearance mode.

## Publishing

**Public node.** A hand-written graph node marked public on a public project. Anonymous readers and
agents without membership see only public nodes; members see all nodes. Repository-derived nodes are
never public. _Avoid_: published node, shared node.

## Journal

**Journal.** A project's dated research log, kept outside the graph: a human journal and an AI
journal. Retired by the owner on 2026-12-12; only the MCP tools still reach it. _Avoid_: diary, notes (as a feature name).

**Human journal.** The journal people wrote in the web app up to v0.3.0. Agents read it and never write
it.

**AI journal.** The journal agents write through MCP. People never edit it.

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
