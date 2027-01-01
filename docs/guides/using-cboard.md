# Using cboard

How to use a cboard project from your own repository, with Claude Code or another agent.
Contributors to cboard itself: see [development.md](../development.md).

cboard runs on your computer. Your projects are in one local SQLite database, and there is no
account, login or token.

## Quick start

1. Install the desktop app. To get the `cboard` command, turn on **Settings > General > Keep the cboard
   command up to date** in it. Without the app, the command is a separate download (see the
   [README](../../README.md#quick-start)).
2. Start it: open the desktop app, or run `cboard serve`. Both listen on `http://127.0.0.1:3847`.
   `cboard serve` has no web page; people work in the desktop app.
3. Once per computer, run `cboard setup`. Add `--dry-run` first to see what it will change.
4. Once per repository, run `cboard init` in it. It uses the project named after the repository, or
   creates one, and writes `.cboard.json`.
5. Run `cboard check`. It should print `CONNECTED`.
6. Run `cboard sync` to add your committed code to the graph.

Then open your agent in the repository and ask it to query the project graph before it works.

### What `setup` and `init` change

`cboard setup` edits your user-level agent settings and keeps everything else in those files:

| Agent | MCP server | `cboard-graph` skill | Session brief |
| --- | --- | --- | --- |
| Claude Code | yes | yes | yes |
| Antigravity | yes | yes | yes |
| Codex | yes | yes | no: tell Codex in `~/.codex/AGENTS.md` to call `whoami` and `query_graph` first |
| Claude Desktop | yes | no | no |

Claude Desktop is set up when its config folder exists. `setup` adds the server to
`claude_desktop_config.json` there:

- Windows: `%APPDATA%\Claude`, or
  `%LOCALAPPDATA%\Packages\Claude_…\LocalCache\Roaming\Claude` for the packaged app
- macOS: `~/Library/Application Support/Claude`
- Linux: `~/.config/Claude`

The entry holds the full path of the `cboard` command, because desktop apps may not see your `PATH`. Run
`setup` again if you move the command. Claude Desktop has no repository folder, so it uses the project
open in the cboard app. Its project tools fail while the app is closed or no project is open. Restart
Claude Desktop after setup: quit it fully, then open it again.

`cboard init` writes `.cboard.json` and adds two cache files to `.gitignore`. Useful options:

- `--name <title>` or `--project <uuid>` picks the project.
- `--sync-hook` also installs a Git hook that syncs code in the background after each commit.

### Other agents

Cursor, VS Code and other MCP clients can run the same stdio server:

```json
{
  "mcpServers": {
    "cboard": { "command": "cboard", "args": ["mcp"] }
  }
}
```

`cboard mcp` uses the project in the repository's `.cboard.json`. It forwards to the running app, and
reads the database directly when the app is not running. An HTTP client can use
`http://127.0.0.1:3847/mcp/p/<project-id>`.

## Fill the graph

You can rerun each command. A rerun with no changes sends nothing.

- `cboard sync` adds files, symbols and imports from your last commit. Run it first, because the
  other two link to the repository node it creates.
- `cboard docs sync` imports committed Markdown: `README.md`, `docs/**/*.md` and ADR folders. Set
  `"docs": {"include": [...], "exclude": [...]}` in `.cboard.json` to change the paths.
- `cboard issues sync` mirrors GitHub issues, not pull requests. It reads them with the `gh` login or
  `GITHUB_TOKEN`. A partial run (`--state open` or `--limit N`) does not mark missing issues as closed.

### Research without a repository

Run `cboard init` in a plain folder that has no `.git` in it or above it. `cboard check` then reports
research-only mode. Skip the sync commands and ask the agent to record questions, sources, excerpts
and claims.

## Daily use

At the start of a session the brief shows the current status, recent activity and graph gaps. Before
the session ends, ask the agent to record its decisions and a status update.

Graph nodes sit in layers:

- **Research:** `question`, `source`, `excerpt`, `claim`, `hypothesis`, `idea`.
- **Planning:** `requirement`, `acceptance_criterion`, `decision`, `plan`, `milestone`, `task`, `risk`,
  `open_issue`.
- **Handoff:** `status_update`, `handoff_note`.
- **Code:** files and symbols from `cboard sync`.
- **Documents:** pages written for people.

Agents can call `graph_guide` for the full list of types, statuses and relations.

You read the graph, and only agents write it. Notebooks, canvases and documents are shared: you and
your agents edit the same content, and an agent can change or delete something you made.

**Changes** in the Graph tab lists what agents changed in the graph, newest first, with who did it and
the reason given for a change. A number on the button and **New** marks show what arrived since you
last looked; click a node, or press Enter on it, to open it.

To find something in the open project, press Ctrl+K, or choose **Search** in the menu of the phone layout, and
type at least two characters. Below the matching
commands, the palette lists text in notebooks, documents, canvases and graph nodes (not code or
handwriting); press Enter or click a result to open that place.

### Pages your agents write

Open **Documents** and choose **From agents** to read the PRD, Research, Plan, Handoff and other pages
agents have written from the graph. If there are none, ask a connected agent to write the project
documents. Pages are for reading only; to change one, ask an agent.

- The list on the left holds each document's pages, with subpages indented. Up and Down move through
  it, and each page ends with links to the previous and next one.
- A number such as [1] is a citation. Click it, or the matching line under **Cited here**, to open
  that node in the graph. A node that is gone is shown in grey.
- **Out of date** means something the page cites has changed since it was written. The note at the top
  names what changed. Ask an agent to refresh the page.

## Pictures in documents

In **Documents**, choose **Insert picture** beside the document's title, paste a picture or copied
picture files, or drop files on the document. PNG, JPEG and WebP work, up to 20 MB, 8192 pixels on a
side and 40 million pixels in all. Animated WebP and other files are refused.

A picture is shown as wide as the page at most and is never enlarged. Click it to select it:
**Alt text and caption** describes it, Backspace or Delete removes it, Enter starts a line below it,
and Ctrl+Z brings it back. Cut, copy and paste keep pictures within the documents of a project; other
apps get only the text. Location and other metadata is removed from a photo before it is stored; a
photo that was taken sideways is saved upright, which re-encodes it.

In a shared project the picture is sent to the other computers too. Until it arrives, they show a
notice in its place.

## Canvas

**Device sizes.** Choose the frame tool (`F`) to list common phone, tablet and desktop sizes; picking
one places a named frame of that size in view. A selected frame has the same list in the inspector
under **Device**, with **Swap W / H**.

**Hide and lock.** Use the eye and lock on a row of the layer list, the row's right-click menu, or
`Ctrl+Shift+H` and `Ctrl+Shift+L`. On a frame or group they cover everything inside. A hidden layer is
not drawn or exported, and nothing snaps to it. A locked layer is drawn, but the canvas does not
select, move, resize or delete it. Both stay in the layer list, where you can select them, undo the
setting, or delete them from the right-click menu. Deleting or moving a frame or group takes its
locked contents with it.

**Equal spacing.** While you move or resize, a layer snaps to the gap its neighbours already have, and
marks show the equal gaps. Hold `Alt` to place it freely.

**Measuring.** With a layer selected, hold `Alt` and point at another one to see the distances
between the two in page units; where they overlap or one holds the other, you see the space between
their matching sides. Point at the frame around the selection, or at empty space in it, to see the
distances to its four edges. Several selected layers are measured as one box.

**Grids.** A selected frame has a **Grid** section in the inspector: show it, and set its size and
colour. It is drawn under the frame's contents and layers in the frame snap to it. Zoomed out until
the cells are too small to read, it is neither drawn nor snapped to.

**Columns.** In the same section, **Show columns** adds columns across the frame: set their
**Count**, the **Margin** at both sides and the **Gutter** between them. They show as light bands under
the frame's contents, and moving or resizing a layer in the frame snaps to their edges. When the
margins and gutters leave no room, or the columns are too narrow to read, none are drawn.

**Auto layout.** Select a frame and, under **Layout** in the inspector, choose **Row** or **Column**.
Its layers line up in the order they stood in. Set the gap, the padding, where they align and how they
are spaced, and **Fit width** or **Fit height** to size the frame to them. `Shift+A` puts the selection
in a new row or column that fits it. A layer in a row or column can be **Fixed**, **Fit** (text and
nested rows and columns) or **Fill** the space. Drag it to another place (a line shows where), drag it
out to free it, or drag a layer in. The arrow keys move it one place. Resizing it by hand makes that
side **Fixed**. Hidden layers take no room. The positions are saved, so exports and older versions of
cboard show the same page. Text set to **Fit** gets a box a little wider than its letters.

**Prototypes.** Select a layer and, under **Prototype** in the inspector, choose the frame it opens.
The frames on offer are those of the page that are shown and not inside another frame. While a linked
layer, or the frame or group around it, is selected, an arrow points to its frame; a red mark means
the link is broken because that frame is gone, hidden or elsewhere. **Go to frame** takes you there,
and **Remove link** takes the link off. A copy of a linked layer, or of a whole frame, still opens the
same frame.

**Present.** Use **Present** in the canvas toolbar, the command palette or `Ctrl+Alt+Enter` to show
one frame at a time, starting at the selected frame. Click a linked layer to open its frame; clicking
elsewhere outlines the linked layers for a moment. `Left` or `Backspace` goes back, `Right` forward,
`Home` to the first frame you saw, and `Esc` leaves. Presenting changes nothing, so it also works in a
read-only project.

**Styles.** A style is a named colour or text size saved in the project. Under fill, stroke and text
size in the inspector, the **Style** button lists them: choose one to apply it, or type a name and
choose **New style from this** to save the layer's current value. With a linked layer selected you can
**Rename** the style, change it with **Save value**, **Detach** the layer, or **Delete style**. Changing
a style changes every layer that uses it, on every page. Changing a layer's colour or size yourself
detaches it. Deleting a style leaves its layers as they look. Copies stay linked. Undo takes back a
style change from the page you made it on. Agents find styles with `get_design_tokens`.

**Copy as CSS.** With one layer selected, use **Copy as CSS** in the inspector or the command palette.
It copies the layer's size, fill, border, corners and opacity, the text settings of a text, and a row
or column as flexbox; the position only when no row or column places the layer. Colours from styles
come as their values, and colours left to the theme are not written.

**Components.** Select layers and press `Ctrl+Alt+K`, or choose **Create component** from a row of the
layer list or from the inspector, to make them a main component. A component can sit on the page or in
a frame, not in a group or in another component. Open **Components** at the foot of the left rail to
place a copy: click a name to put one in view, or drag it onto the canvas. The same list holds a UI kit
(buttons, fields, cards, navigation, dialogs and more). Type in the box above it to search.

Changing the main component changes every copy. A copy can be moved and resized; resizing scales its
contents as resizing a group does, and **Reset size** takes it back. Double-click a copy to select a
layer inside it, where you can change its text, its colours and whether it is hidden. These changes
belong to that copy only, and **Reset overrides** removes them. **Go to main** shows the main component;
a UI kit component is first put on the open page. **Detach** turns a copy into ordinary layers.

A component made from a row or column fits what is in it, so a copy grows when its text does, and the row
or column it stands in moves along. Resizing such a copy lays its contents out again instead of scaling
them.

A copy can hold copies of other components, but no component can contain itself. Deleting a main
component takes it off the page and its copies keep working; undo brings it back, and so does
**Go to main** on one of its copies. A copy whose component is gone shows as **Missing component**.
Older versions of cboard do not draw copies.

**A picture for agents.** An agent that reads a frame with `inspect_ui_frame` can ask for a picture of
it as well (`picture: true`). It shows what the app draws and exports: pictures, copies of components,
shared styles, design tokens in the mode asked for, and no hidden layers. The longest side is at most
1568 pixels. One thing differs: the canvas and its exports do not know design tokens yet, and draw a
layer whose colour is a token in the default colour. When there is no picture, because the node is hidden, empty or too large, the reply says
why.

**Icons.** The **UI kit** list under **Components** also holds about 140 icons from
[Lucide](https://lucide.dev) (ISC licence). Search by name or by what it shows, then click one to put
it in view or drag it onto the canvas. With an icon selected, the inspector changes which icon it is,
its colour and its line width (2 is Lucide's own, on a box of 24). An icon put on the page itself, not
in a frame, has no colour of its own and follows the theme. An icon keeps its shape square in
the middle of its box, and its lines grow with it. **Copy as CSS** gives the box, colour and line
width, and names the icon; CSS itself cannot draw it. An older version of cboard shows a box in
place of each icon and keeps the icon when it saves.

Agents write an icon with `write_scene_ops` as a `VectorPath` whose meta has `shape: "icon"` and
`icon: "<Lucide name>"`. A name cboard does not have is refused.

## Narrow windows

The window can be made as small as 360 by 360. Below 960 wide, the side panels (layers and
inspector, notebook list, page thumbnails, graph panels) stay closed and open over the page. Open one
with its button in the top bar (the thumbnails with their own arrow, or `Ctrl+\` for the panel), and
close it with `Escape`, a click beside it or the same button. A wider window brings your own layout
back; a narrow one changes no saved setting.

Below 600 wide, or below 960 wide and 480 high, the window has the layout of a phone. Canvas, Notebooks,
Documents and Graph are at the bottom, or at the left when the window is low. The menu button at the top
right opens a sheet with Search, all projects, Share, Settings, the theme, the connection and, when there is
one, a new version. Pull its handle up or click it for the full height; pull it down, click beside it or press
`Escape` to close it. The notebook toolbar is still made for a wider window.

In the layout of a phone:

- **Canvas.** You can look at a canvas and make light edits, but not draw, resize or add layers. **Layers** opens
  a sheet with the page's layers and the project's pages. With a layer selected, the bar at the bottom has
  **Move**, **Edit text**, **Colour** and **Delete**. A drag pans the canvas; choose **Move** first to drag the
  layer. **Delete** acts at once and offers **Undo** for a few seconds.
- **Graph.** Click a node to read its details in a sheet; the graph above it can still be moved. The graph's
  settings open in a sheet too.
- **Settings.** A list of General, Appearance, Remote / Relay and Join a project. Each opens a page of its own.
  The workspace, the keyboard shortcuts and Server & MCP need a wider window.

## Touch and pen

This has not been tried on a touch screen or with a pen.

Windows, macOS and Linux pass a touch or a pen to cboard as a mouse, so both draw and click like one.
There is no pen pressure, no palm rejection and no two-finger gesture on a touch screen. Touchpad pinch
and scroll work as before.

## Export

Export works in a read-only project and includes text you are still typing. If you type a file name
without its extension, cboard adds it; if a file with that longer name already exists, cboard does not
replace it and says so.

### The graph

With cboard running, run `cboard graph export --out graph.json` in the repository to write the graph's
nodes and relations as JSON. Without `--out` it goes to the terminal. A file that is already there is
replaced, but only once the export is complete.

- `--layers research,planning` writes only those layers. Without it, every layer is written.
- `--lifecycles superseded,withdrawn` writes nodes in those lifecycles instead of the active ones.
- `--skeleton` leaves out bodies and sources, for a much smaller file.

Only active relations between two nodes in the file are written. A body too long to read in one piece is
cut and marked `bodyTruncated`, and the command says how many were.

### Clean up

With cboard running, run `cboard clean` in the repository to see how many items each graph check found.
It changes nothing.

- `cboard clean --check orphans` lists every item of one check.
- `--format json` prints the result as one JSON object.

Ask your agent to clean up what you find. Treat `missingFiles` as a list to review, not to delete.

### A document

In **Documents**, open a document and choose **Export** beside its title, or run **Export Document as
Word** or **Export Document as Markdown** from the command palette (Ctrl+K). The save dialog suggests
the title as the file name.

- **Word (`.docx`)** keeps headings, paragraphs, quotes, lists, code, dividers, text styles and
  colours, fonts, sizes, alignment, indents, links and pictures with their alt text and captions.
  Open it in Word, LibreOffice or Google Docs.
- **Markdown (`.md`)** keeps headings, quotes, lists, task boxes, code, dividers, bold, italic,
  strikethrough and links. Markdown has no underline, colour, highlight, font, size, alignment or
  indent outside lists, so that text is written plain. Pictures are kept inside the file as data
  links at its end, so the one file can be moved or sent; some sites, GitHub among them, do not show
  them.

Ink drawn on a document is not exported.

A link whose address is not a valid URI is written to Word as plain text.

### A canvas

Choose **Export** in the canvas toolbar, or run **Export Canvas as SVG**, **PNG** or **PDF** from the
command palette. With one frame selected you get that frame and what is in it, at exactly its size.
Otherwise you get the open page, cropped to its content with a margin. Colours are those of the light
theme; selection, guides and the grid are left out.

- **PNG** is twice the size on screen. A very large page is refused: export it as SVG or PDF.
- **PDF** keeps text you can select and search, with its fonts embedded.
- **SVG** keeps text as text and names the fonts without embedding them, so it can look different on a
  computer without those fonts.

### A notebook

Choose **Export** beside the notebook's title, or run **Export Notebook as PDF** (every page, in order)
or **Export Notebook Page as PNG** (the open page) from the command palette. Pages keep their paper,
ink, highlighter and text boxes, and pages of an imported PDF are exported as pictures.

## PDF files

In Notebooks, choose **Import PDF**, or drop a `.pdf` file on the notebook. The pages join the open
notebook, or a new one named after the file when none is open. A file may be up to 50 MB and 498
pages.

Draw, highlight, erase, lasso and add text boxes on a PDF page as on any other page. Deleting one of
its pages from the page list removes the whole PDF and what was written on it, and cannot be undone.

In a shared project the PDF file is sent to the other computers too. Until it arrives, they show a
notice in place of its pages, with the ink and text on them.

## Move or back up one project

A project can be saved as one `.cboard` file and imported again, on this computer or another.

- **Export:** in the project's settings, choose **Export…**. Only the owner can. Archived projects
  can be exported too.
- **Import:** on Home, choose **Import project…**. The imported project is private and yours. If the
  project is already there, you get a second, separate one; nothing is overwritten.

```sh
cboard project export "My project" --out my-project.cboard   # never replaces a file
cboard project import my-project.cboard
```

Both work while the app runs.

**The file is not encrypted.** It holds the canvases, documents and notebooks, the knowledge graph
with its history, older whiteboards and journals, and every stored file, including pictures and
PDFs you no longer use. It does not hold access tokens, invite links, members, names or email
addresses of users, or folder paths. Text and layers you deleted are removed from it; text you
deleted can still be in the rows of older whiteboards and journals.

The file is a normal zip with readable text inside. Its format is described in
[the format document](../adr/0005-project-export-file.md), and later versions of cboard keep reading
it.

## Share a project

Sharing connects computers through a relay. Anyone can run one: see
[the relay setup](../../deploy/oracle-relay/).

```sh
cboard sync share <project-id> --relay https://relay.example.com   # prints an invite link
cboard sync join "cboard://join?..."                               # on the other computer
cboard sync status
```

Everyone with the invite link can read and edit the project, so send it privately. The relay stores
the project's content unencrypted, so use one you trust.

### Who else is here

While a shared project is open, the top bar shows the other people in it. There are no accounts, so
each app gets a new anonymous name, such as "Anonymous Otter", every time it starts. Hover over a
circle to read the name. On the canvas you see the cursors and selections of people who are on the
same page as you.

Click a person to follow their page, pan and zoom. Following stops when you pan, zoom or change page
yourself, press Escape, they leave, or they start to follow you. Someone who closes the app or loses the connection disappears
after a few seconds. These messages are sent only for shared projects and are never stored.

## Settings

Open **Settings** in the app to change the theme and your display name, and to rename, archive,
restore or delete a project.

### Closing the window

Closing the window leaves cboard running in the system tray, so your agents stay connected. Click the
tray icon, or start cboard again, to bring the window back. The tray menu also has **Copy MCP URL** and
**Quit**. `Ctrl+Q` (`Cmd+Q` on macOS) quits too.

Turn off **Keep running in the tray** in Settings to make closing the window quit. Some Linux desktops
show no tray icons; there, closing the window always quits.

### Updates

cboard asks GitHub for the latest release when it starts and once a day while it runs. When there is a
newer one, an **Update** button with its version appears in the top bar. In the layout of a phone it is
in the menu, and the menu button has a mark. Pre-releases are not offered. If GitHub cannot be reached,
nothing is shown.

Press **Update** to download the new version; press the button again to cancel. When it has finished,
**Restart to update** closes cboard (asking about unsaved changes, as always), installs the new version
and opens it. Nothing is downloaded or installed without a click. cboard only installs a download that
carries the signature of the release key.

| Your copy | What Update does |
|---|---|
| Windows `.msi` | Downloads and installs. Windows asks for administrator approval. |
| macOS app | Replaces the app, if its folder can be written to. Move it out of the disk image first, to Applications. |
| Linux `.AppImage` | Replaces the `.AppImage` file, if its folder can be written to. |
| Anything else (`.deb`, a build of your own) | Opens the [download page](https://codyn06.github.io/cboard/). A `.deb` belongs to the package manager: install the new one yourself. |

The button also opens the download page for a release that has no signed update file. If an update
fails, the version you have keeps working: the button says **Retry update**, its tooltip and
**Settings > General** say why, and the button beside it opens the download page.

**Settings > General** shows the installed version and links to the release notes. **Check now** asks
right away. Turn off **Check for updates automatically** to stop the automatic requests; **Check now**
still works.

### The `cboard` command

The app comes with the `cboard` command of its own version. **Settings > General > Keep the cboard command
up to date** is off at first, and shows which copy a terminal finds. Turn it on to:

- **replace that copy** with the app's, if it is older. It stays where it is, for example in
  `~/.cargo/bin`.
- **install one**, if there is none: in `%LOCALAPPDATA%\Programs\cboard\bin` on Windows, which is added to
  your `PATH`, and in `~/.cboard/bin` on macOS and Linux, where Settings shows the line to add to your
  shell's settings.

From then on the app replaces an older copy each time it starts, so **Restart to update** updates both. It
needs no administrator approval. Agent sessions that are running keep the old version until they restart.

cboard never replaces a newer copy, a link, or one in a protected folder. If you delete the copy, it does
not come back by itself. Other copies are listed, and left alone. A copy you built yourself is replaced too
once it is older, by the one from the release.

Uninstalling the app leaves the command there. Delete it yourself if you do not want it.

The app writes errors and crashes to `logs/cboard.log` in its data folder; the file stays on your
computer. **Settings > General > Open log folder** opens the folder.

### Database copies

cboard copies the database into `backups` in the data folder, once a day while the app or `cboard serve`
runs, before an update changes its layout and before a restore. It keeps the last 7 daily, 2 update and
2 restore copies, at most 5 GB together. A copy on the same disk does not protect you against a failed
disk.

**Restoring a copy** replaces the whole database, so every project, with that copy. In the app, open
**Settings > General**, press **Restore a copy…** beside **Database copies**, choose one and confirm.
cboard closes (asking about unsaved changes, as always), starts again and restores it. From a terminal:

```
cboard db copies
cboard db restore <NAME>
```

`cboard db restore` asks first; `--yes` skips the question. Both commands take `--data-dir PATH`. There is
no HTTP or MCP way to restore, so agents cannot do it.

- **Nothing else may have the database open.** Quit the app (for the command), stop `cboard serve` and
  close agents that use `cboard mcp`. Otherwise the restore is refused.
- **The database is copied first**, so restoring that copy undoes a restore. A restore also needs free
  disk space for one more copy.
- **A restore happens completely or not at all.** A damaged copy, a file that is not a cboard database,
  a copy from a newer version of cboard, a full disk or a crash leaves your database as it was.
- **When your database is damaged**, it cannot become a copy to go back to. cboard says so and asks again.
  If you agree, it keeps the damaged files, as they are, in a `damaged-…` folder in `backups`, and restores
  the copy. It never deletes that folder; delete it yourself when you no longer need it. If the app cannot
  start because of the damage, it offers the newest copy.
- **Shared projects** then catch up with what the relay has, so changes others received come back.
  A project shared after the copy was made is no longer shared, and one you stopped sharing since then
  is linked to its old room again.

## Moving from v0.3.0

- The browser app is gone, and so are `cboard serve --open`, `--web-dir` and `--web-dist`.
  `CBOARD_WEB_DIST` is ignored. Use the desktop app.
- Your data stays. Whiteboards are copied into the project's canvases. Agents can read the journals
  through MCP, but the app has no screen for them.
- PDF files can be imported into notebooks again: see [PDF files](#pdf-files).
- v0.3.0 does not offer the new version as an update. Download the installer and run it.

## Moving from the npm package or the hosted service

Hosted mode and the `@codyn06/cboard` npm package are retired. To switch a repository:

1. Remove `server`, `projectId`, `tokenFile` and `tokenEnv` from `.cboard.json`.
2. Remove the old `cboard` entry from `.mcp.json`, and any hook that runs `npx @codyn06/cboard`.
3. Run `cboard setup`, then `cboard init`.

`cboard connect` still exists. Its browser login, tokens, `--renew` and `--reference` work only with an
older hosted server.

## Troubleshooting

- **`graph unreachable`:** cboard is not running. Open it, or run `cboard serve`.
- **Port 3847 is in use:** another cboard is already running, perhaps in the tray. Use that one, or run
  `cboard serve --port <n>` and set `server` in `.cboard.json` to match.
- **The agent has no cboard tools:** rerun `cboard setup`, then restart the agent. In Claude Code,
  check `/mcp`.
- **Wrong project:** check `projectId` in `.cboard.json`.
- **`docs sync` or `issues sync` says the repository node is missing:** run `cboard sync` first.
