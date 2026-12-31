# cboard product definition

These are the product's requirements, approved by the owner and last amended on 2026-12-29. Where
another document disagrees, this one wins. Each section describes the current product; anything not
built yet is under a "Not built yet" or "Deferred" heading. Terms are in the
[glossary](../GLOSSARY.md), and open work is in GitHub issues.

## 1. Product

cboard is a local-first workspace where people and AI agents work on the same project. It runs on the
user's own computer. Each **project** has:

1. one **scene** that people and agents edit together: notebooks, canvases, typed documents, PDF
   annotations and design frames;
2. one **knowledge graph** of research, plans, decisions and handoffs, which only agents write;
3. **document pages**: readable, cited pages that agents write from the graph for people.

External agents connect through MCP. Projects can be shared between computers through a relay. cboard
itself never calls an AI model.

## 2. Clients and hosting

- **One client.** The GPUI desktop app (`crates/cboard-desktop-gpui`) is the only client.
- **Local server.** The app runs the API and the MCP endpoint inside its own process. They accept
  connections from the same computer only and use one SQLite database. There are no accounts, logins
  or tokens: the person using the app is the owner. `cboard serve` runs the same server without the
  app.
- **Running in the background.** Closing the window keeps the app, its server and MCP running in the
  system tray, where the user can reopen the window, copy the MCP URL or quit. A setting turns this
  off, so that closing quits. Where the desktop has no tray, closing always quits. Starting cboard
  again shows the running window.
- **Unsaved edits.** Closing, quitting, or leaving a read-only project or page never drops unsaved
  edits without asking.
- **Updates.** The app checks for a newer release at start and once a day; a setting turns this off. One
  click downloads the release and a second one restarts the app to install it. Only files covered by the
  release signature are installed. Copies that cannot replace themselves open the download page.
- **Window size.** The window shrinks to 360 by 360. Below 960 wide, side panels lie over the page. Below
  600 wide, or below 960 wide and 480 high, it has a phone's layout: tabs at the bottom or the left, and a
  menu sheet. The screens themselves are not fitted to a phone yet. Touch and pen act as a mouse on
  Windows, macOS and Linux.
- **Other computers.** Projects sync through a relay, which anyone can host (section 9).

### Not built yet

- Offering newer versions to installs of v0.3.0 and older.
- Pen pressure, palm rejection and touch gestures. The app's UI library does not report them on desktop.
- An app for iPhone and iPad, designed for together; Android comes later. A phone has full notebooks and
  documents, a read-only graph, and a canvas to look at with light edits: select, move, edit text, change
  colour and delete. A phone cannot draw, resize or add layers on a canvas, and does not host MCP for
  agents. Tablets keep full canvas editing. Each device keeps its own copy and syncs through a relay.
  [ADR 0006](adr/0006-mobile-scope.md) records the scope.
- A screen for marking a graph node public.

## 3. Scene

- **One scene per project.** Everything in it is a node of one Loro document. SQLite keeps a snapshot,
  a log of updates and searchable copies. [ADR 0004](adr/0004-unified-scene-graph.md) explains the
  design and the saved formats.
- **Shared content.** The scene has no human-only or agent-only parts. People and agents edit the same
  nodes, and an agent may change or delete a node a person made.
- **Agent access.** Agents read and write the scene through MCP. A write applies completely or not at
  all, and is labelled as an agent's. Internally the server checks each write for the `board:write`
  permission and the editor role. A local agent acts for the owner, so it always passes; nobody has to
  grant anything.
- **Files.** A notebook can hold imported PDFs to write on. Typed documents hold PNG, JPEG and WebP
  pictures with alt text and a caption. These files sync with a shared project.
- **Canvas layers.** Layers can be grouped, hidden and locked, and frames can show a grid. A project has
  named colour and text styles; a layer linked to a style follows its changes, and setting the value
  directly detaches it.
- **Auto layout.** A frame or component can place its children in a row or column with padding, gap and
  alignment. Children are a fixed size, fit their content or fill the space. The positions are stored, so
  exports, agents' reads and older versions show the same page. Every write is laid out, also an agent's,
  and so are changes merged from another computer.
- **Components.** A component is a main layer and copies that follow it. A copy may override the text,
  fill, stroke and visibility of single layers, and can be reset or detached. A component cannot contain
  itself. Deleting a main leaves its copies working. People and agents can also place components from a
  built-in UI kit.
- **Icons.** The canvas has a set of Lucide icons (ISC licence). An icon is a layer with its own colour
  and line width, drawn the same on the canvas, in exports and in agents' pictures. An older version
  shows an outlined box and keeps the icon.
- **Pictures for agents.** An agent reading a frame can ask for a picture of it, drawn as the app draws
  and exports it.
- **Prototypes.** A layer can link to a frame on its page. Presenting shows one frame at a time and
  follows these links. It changes nothing, so it works in read-only projects.
- **Export.** Typed documents export to Word and Markdown, canvas pages and frames to SVG, PNG and PDF,
  and notebooks to PDF and PNG. Export also works in read-only projects.
- **Separate from the graph.** Editing the scene never changes the graph. Scene text can link to graph
  nodes.

## 4. Knowledge graph

The graph is the project's memory. It replaces separate research notes, plans and handoff documents:
agents query it instead of rereading files.

### Who writes it

Only agents write the graph, by submitting contributions through MCP. `cboard sync` writes code nodes
the same way. People read the graph and steer it through the scene and through their agents. Nothing
updates the graph automatically when the scene changes.

### What it holds

| Layer | Node types |
| --- | --- |
| Research | Question, source, excerpt, claim, hypothesis, idea |
| Planning | Requirement, acceptance criterion, decision, plan, milestone, task, risk, open issue |
| Handoff | Status update, handoff note |
| Whiteboard | Interpretation of an older whiteboard |
| Project context (optional) | Repository, module, file, symbol, dependency, config |
| Documents | Document page (section 5) |

- Every node has a type, title, Markdown body, revision, author and provenance. Provenance says where
  the content came from: an excerpt, a file at a commit, a contribution or a URL.
- Relations are typed, for example `supports`, `contradicts`, `answers`, `implements`, `depends_on`,
  `tests`, `part_of` and `supersedes`. Evidence is a relation, not a separate node. `supersedes` means
  complete replacement; `amends` means a partial change and must state its scope and reason.
- Types, relations and statuses come from a fixed list, which agents get from `graph_guide`. An
  unknown type or relation is rejected. An unknown status is applied with a warning.
- **History is kept.** A change creates a new revision. Agents withdraw a node by giving a reason; it
  is then hidden by default but stays stored.
- **Disagreement is kept.** Contradictory claims stay as separate nodes joined by `contradicts`.

### How changes are applied

A deterministic Reviewer checks each contribution (section 6). It applies the whole contribution at
once, with no human approval, or rejects all of it and tells the agent why. The agent then rereads and
resubmits. A contribution is rejected when:

- it was based on a revision that has since changed;
- it duplicates an existing node of the same type (the same name, alias or client key, or a very
  similar title);
- a type, relation or field is invalid;
- it is too large.

**Applied does not mean true.** The Reviewer checks structure, not facts. The product says "structurally
checked" or "applied", and never "verified".

### Graph view

People see the graph as a read-only, interactive diagram: pan, zoom, search, and select a node to see
its details, sources and relations. They can filter by kind and status, show or hide code, and hide
superseded or archived nodes. `contradicts` and `supersedes` relations are drawn as dashed
lines. Only a bounded part of a large graph is drawn.

Not built yet: telling node kinds apart without relying on colour, and filtering relations by how they
were found (read from code, or inferred).

### Code in the graph

A project does not need code; cboard also serves general research. When there is a repository,
`cboard sync` parses the committed files into code nodes and relations such as `contains`, `imports`
and `calls`.

- A person, an agent or a Git hook runs it on a local checkout. There is no MCP tool for it.
- Each code node records its repository, commit, path and lines, and whether it was read directly from
  the code or inferred by matching names.
- Code missing from a newer commit is marked superseded, not deleted.
- cboard writes no summaries of code. Agents may add their own nodes that link to it.
- Code nodes are never public (section 9).

## 5. Documents

A **document** is an ordered set of pages that agents write for people to read. The pages are graph nodes
in their own layer, so they are reviewed and versioned like the rest of the graph.
[ADR 0002](adr/0002-documents-are-agent-written-graph-pages.md) explains why.

- The core documents are PRD, Research, Plan and Handoff. Agents may add pages and further documents.
- Each document opens with an Overview page. Pages nest at most one level.
- Page text cites graph nodes. The Reviewer rejects a page that cites a missing node, a node the page
  may not show, or another page, and warns about factual paragraphs with no citation.
- Pages are a reading layer, not a source. Nothing cites them, and ordinary graph queries leave them
  out.
- A page becomes **stale** when a node it cites changes after the page was written. `graph_health` lists
  stale pages so that agents can refresh them.
- `render_view` returns a document as Markdown with its citations as footnotes.
- People read the pages in the app, under **From agents** in the Documents tab, beside their own typed
  documents and the repository's Markdown files. Citations open the graph node, stale pages are marked
  and name what changed, and nothing there can be edited.

Agents follow the [document convention](agents/document-convention.md), which `graph_guide` also serves.

## 6. Built-in roles

### Contribution reviewer

The Reviewer is part of the server, separate from people and agents. It follows fixed rules and uses no
AI model. It checks structure, types, relations, size, provenance and base revisions, then applies the
contribution in one transaction.

- It never invents or changes content, and never removes a legitimate disagreement.
- An error while checking never applies a contribution; it is rejected back to the agent.
- Its approval never counts as a human review, and no agent approves its own contribution.

### Deferred: answering assistant

A read-only assistant that answers questions from the graph and the scene. It would say which statements
the graph supports, treat everything it reads as untrusted, and be unable to change anything. It needs a
decision on inference first (section 11).

## 7. MCP

- **What agents can do.** Read and write the scene, query the graph, submit contributions and read
  documents. The tools are defined in `crates/cboard-server/src/mcp/tools.json`.
- **Transport.** Streamable HTTP at `/mcp`, stateless. `cboard mcp` offers the same tools over stdio.
- **Access.** The server accepts local connections only and checks the `Host` and `Origin` headers, so
  that a web page cannot call it. It needs no token and treats the caller as the owner's agent.
- **One project per call.** The URL or a header names the project; otherwise it is the project open in
  the app. That is why there is no `list_projects` tool. Every call is checked for that project and
  action.
- **Clients.** Claude Code, Codex, Antigravity, Cursor, VS Code and other local MCP clients. claude.ai
  and ChatGPT need a public server, so they are not supported.

## 8. Permissions

| Who | Scene | Graph | Document pages | Project settings and sharing |
| --- | --- | --- | --- | --- |
| Owner (the person using the app) | Read and write | Read | Read | Change |
| Agent connected over MCP | Read and write, including what people made | Read and contribute | Read and contribute | None |
| `cboard sync` | None | Contribute code nodes | None | None |
| Reviewer | None | Read, and apply contributions | Read, and apply contributions | None |

The server also knows admin, editor and viewer roles. Only a project imported from the retired hosted
service can have members with them. A viewer can only read. An editor can also edit the scene, and an
admin can also rename the project.

1. An agent never has more rights than the person it acts for.
2. A lost or reduced permission takes effect on the next request or sync message.
3. **Archive and delete.** Only the owner archives, restores or deletes a project, in the app. An archived
   project is read-only for everyone and hidden from the main list; restoring it brings back its previous
   visibility. Only an archived project can be deleted. Deletion is immediate and permanent, and keeps
   only a record of who deleted which project and when. See
   [ADR 0001](adr/0001-archive-is-the-undo-window-for-project-deletion.md).
4. **Rename and visibility.** The owner or an admin renames a project (1 to 200 characters; names can
   repeat). Only the owner makes it public or private. Neither works on an archived project, and both
   are recorded with the old and new value.
5. **Personal settings.** People change their own display name. The theme (light, dark or match system)
   belongs to the device and is not stored on the server.

## 9. Sharing

**Through a relay.** The owner creates a `cboard://join` invite link. Everyone with the link can read
and edit the project, so it should be sent privately. The relay passes on and stores the scene and the
graph unencrypted, so the owner should choose a relay they trust.

**Who is here.** While a shared project is open, each app shows the others under an anonymous name and
colour made from a random id that is new each time the app starts, with their cursors and selections on
the same page. Anyone can follow another person's view. These messages pass through the relay and are
never stored.

Not built yet: choosing, when joining a project, everything or notes only. Computers offer the choice
too, and phones suggest notes only ([ADR 0006](adr/0006-mobile-scope.md)).

**Public projects.** A project can be marked public, but no server publishes projects today. These rules
bind any future public server:

- Public means readable without a login. It never allows editing.
- Graph nodes are hidden from the public until each one is marked public. The owner, an admin or an
  editor marks a node, or an agent acting for one of them asks for it. Marking does not change the node.
- Nodes that come from a repository can never be marked public.
- A document page is public only when every node it cites is.
- An archived project is hidden from the public.
- Publishing a project never exposes credentials, private repositories or other projects.

## 10. Not planned

Research jobs, notebooks that run analysis code, a question-and-answer system, autonomous research, a
general grants framework, and social features. Forks, stars and comments are wanted later. Version
history and pull requests for users are out of scope.

## 11. Open decisions

1. **Inference.** Whether cboard gets an answering assistant, where its model runs, and who pays. If it
   does, credentials never reach a client, and the model's weights, code and training data must all be
   open source.
