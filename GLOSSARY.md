# Glossary

## Scene

**Scene.** The content of a project that people and agents edit together: notebooks, canvases,
documents, PDF annotations and design frames. Each project has one, separate from the graph. It has no
human-only or agent-only parts.
_Avoid_: workspace, shared board.

**Scene node.** One item in the scene, such as a notebook, a text block, a canvas or a frame. An agent
may change or delete a scene node a person made.
_Avoid_: graph node (that is knowledge, which only agents write).

## Clients and sync

**Desktop app.** The GPUI app, cboard's only client since 0.4.0. It runs the local server itself and,
by default, keeps it running in the tray when its window is closed.
_Avoid_: web app, web UI, primary client (there is no other).

**Relay.** A small server that passes sync updates between the computers sharing a project. Anyone can
host one.
_Avoid_: hosted server, cloud.

**Invite link.** A `cboard://join` address that lets another computer join a shared project. Everyone who
has it can read and edit the project.

**Light edits.** The changes a phone can make to a canvas: select, move, edit text, change colour and
delete. Drawing, resizing and adding layers are not light edits. Not built yet.

**Notes only.** The choice, when joining a project, to take its notes instead of everything. Not built
yet.

## Project lifecycle

**Active project.** A project that can be read and written according to each principal's rights.

**Archived project.** A project its owner has archived: hidden from the main project list and from
anonymous readers, read-only for every principal, data kept, and restorable by the owner.
_Avoid_: closed, disabled, soft-deleted project.

**Project deletion.** The owner's permanent, immediate removal of an archived project and all of its
data. Only a minimal lifecycle record (who, when, which project) remains.
_Avoid_: purge, hard delete.

**Project rename.** Changing a project's display name. The owner or an admin does it on an active
project; the project id and links stay the same.
_Avoid_: retitle, move.

**Theme.** The colour scheme of the desktop app on one device: light, dark or match system (follows the
operating system). It is not stored on the server and does not change project content.
_Avoid_: skin, appearance mode.

## Publishing

**Public node.** A hand-written graph node marked public on a public project. People outside the project
would see only public nodes. Nodes that come from a repository are never public. No server publishes
projects today. _Avoid_: published node, shared node.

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

## Retired

**Board (whiteboard).** The canvas used before the scene, either a person's or an agent's. No client shows
boards; the scene holds a copy, and no MCP tool reaches the originals. Their tables are named `whiteboard*`.

**Journal.** A dated log that a project had, one for people and one for agents. No client shows it;
agents can read the copy in the scene. _Avoid_: diary, notes (as a feature name).

**Hosted mode.** The old online service, with accounts, tokens and sign-in. Code or docs marked "hosted" or
"legacy" refer to it.
