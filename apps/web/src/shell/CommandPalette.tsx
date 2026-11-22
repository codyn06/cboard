import { useEffect, useId, useMemo, useRef, useState } from "react";
import { COMMAND_LABEL, runCommand, useAvailableCommands, type CommandName } from "./commands.js";
import { Icon, type IconName } from "./Icon.js";
import { DOC_KINDS, DOC_LABEL, navigate, to, type AppRoute } from "./route.js";

/**
 * Command palette (Ctrl/Cmd+/): jump to a view, board, document, project or node, or run a
 * command of the open view. Ctrl/Cmd+K is not used because Excalidraw binds it to "add link".
 * Fully keyboard operable: the input is a combobox over a listbox (aria-activedescendant).
 */
export interface PaletteContext {
  projectId: string | null;
  projects: { id: string; title: string }[];
  signedIn: boolean;
  onSignIn: () => void;
  onSignOut: () => void;
  onShortcuts: () => void;
  onSettings: () => void;
}

interface Item {
  id: string;
  group: string;
  label: string;
  hint?: string;
  icon: IconName;
  keywords?: string;
  run: () => void;
}

interface BoardRow {
  id: string;
  name: string;
  surface: string;
}
interface NodeRow {
  id: string;
  title: string;
  type: string;
}

const COMMAND_ICON: Record<CommandName, IconName> = {
  fit: "fit",
  "zoom-in": "search",
  "zoom-out": "search",
  "zoom-reset": "search",
  "pen-mode": "pen",
};

const go = (route: AppRoute) => () => {
  navigate(route);
};

function matches(item: Item, query: string): boolean {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  const text = `${item.label} ${item.group} ${item.keywords ?? ""}`.toLowerCase();
  return words.every((w) => text.includes(w));
}

export function CommandPalette(props: PaletteContext & { open: boolean; onClose: () => void }) {
  const { open, onClose, projectId } = props;
  const dialog = useRef<HTMLDialogElement>(null);
  const input = useRef<HTMLInputElement>(null);
  const [query, setQuery] = useState("");
  const [active, setActive] = useState(0);
  const [boards, setBoards] = useState<BoardRow[]>([]);
  const [nodes, setNodes] = useState<NodeRow[]>([]);
  const commands = useAvailableCommands();
  const listId = useId();

  useEffect(() => {
    const el = dialog.current;
    if (!el) return;
    if (open && !el.open) {
      setQuery("");
      setActive(0);
      el.showModal();
      input.current?.focus();
    } else if (!open && el.open) el.close();
  }, [open]);

  // Boards of the current project, loaded when the palette opens.
  useEffect(() => {
    if (!open || !projectId) return;
    let live = true;
    fetch(`/v1/projects/${encodeURIComponent(projectId)}/boards`, { credentials: "same-origin" })
      .then((r) => (r.ok ? (r.json() as Promise<{ boards?: BoardRow[] }>) : { boards: [] }))
      .then((data) => {
        if (live) setBoards(Array.isArray(data.boards) ? data.boards : []);
      })
      .catch(() => {
        if (live) setBoards([]);
      });
    return () => {
      live = false;
    };
  }, [open, projectId]);

  // Graph nodes matching the query (server search), after a short pause in typing.
  useEffect(() => {
    if (!open || !projectId || query.trim().length < 2) {
      setNodes([]);
      return;
    }
    let live = true;
    const timer = setTimeout(() => {
      const params = new URLSearchParams({ text: query.trim(), limit: "8" });
      fetch(`/v1/graph/projects/${encodeURIComponent(projectId)}/query?${params}`, {
        credentials: "same-origin",
      })
        .then((r) => (r.ok ? (r.json() as Promise<{ nodes?: NodeRow[] }>) : { nodes: [] }))
        .then((data) => {
          if (live) setNodes(Array.isArray(data.nodes) ? data.nodes.slice(0, 8) : []);
        })
        .catch(() => {
          if (live) setNodes([]);
        });
    }, 200);
    return () => {
      live = false;
      clearTimeout(timer);
    };
  }, [open, projectId, query]);

  const items = useMemo(() => {
    const all: Item[] = [];
    if (projectId) {
      all.push(
        {
          id: "v-boards",
          group: "Go to",
          label: "Whiteboards",
          icon: "boards",
          run: go(to(projectId, "boards")),
        },
        {
          id: "v-graph",
          group: "Go to",
          label: "Knowledge graph",
          icon: "graph",
          run: go(to(projectId, "graph")),
        },
        {
          id: "v-docs",
          group: "Go to",
          label: "Document views",
          icon: "doc",
          run: go(to(projectId, "docs")),
        },
        {
          id: "v-journal",
          group: "Go to",
          label: "Journal",
          icon: "journal",
          keywords: "journal log",
          run: go(to(projectId, "journal")),
        },
      );
      for (const kind of DOC_KINDS)
        all.push({
          id: `d-${kind}`,
          group: "Documents",
          label: DOC_LABEL[kind],
          icon: "doc",
          keywords: "document view",
          run: go(to(projectId, "docs", { doc: kind })),
        });
      for (const b of boards)
        all.push({
          id: `b-${b.id}`,
          group: "Whiteboards",
          label: b.name,
          hint: b.surface === "ai" ? "AI board" : "Human board",
          icon: "boards",
          keywords: "board whiteboard",
          run: go(to(projectId, "boards", { boardId: b.id })),
        });
    }
    for (const name of commands)
      all.push({
        id: `c-${name}`,
        group: "Commands",
        label: COMMAND_LABEL[name],
        icon: COMMAND_ICON[name],
        run: () => {
          runCommand(name);
        },
      });
    for (const p of props.projects)
      if (p.id !== projectId)
        all.push({
          id: `p-${p.id}`,
          group: "Projects",
          label: p.title,
          icon: "projects",
          keywords: "project switch",
          run: go(to(p.id, "graph")),
        });
    all.push(
      {
        id: "a-shortcuts",
        group: "Help",
        label: "Keyboard shortcuts",
        hint: "?",
        icon: "keyboard",
        run: props.onShortcuts,
      },
      {
        id: "a-settings",
        group: "Account",
        label: "Settings",
        icon: "settings",
        keywords: "theme dark rename visibility display name",
        run: props.onSettings,
      },
      props.signedIn
        ? { id: "a-out", group: "Account", label: "Sign out", icon: "close", run: props.onSignOut }
        : { id: "a-in", group: "Account", label: "Sign in", icon: "share", run: props.onSignIn },
    );
    const q = query.trim();
    const shown = q ? all.filter((i) => matches(i, q)) : all;
    if (projectId)
      for (const n of nodes)
        shown.push({
          id: `n-${n.id}`,
          group: "Graph nodes",
          label: n.title,
          hint: n.type.replaceAll("_", " "),
          icon: "graph",
          run: go(to(projectId, "graph", { nodeId: n.id })),
        });
    return shown;
  }, [projectId, boards, commands, props, query, nodes]);

  const safeActive = items.length ? Math.min(active, items.length - 1) : -1;
  const groups = useMemo(() => {
    const out: { name: string; items: { item: Item; index: number }[] }[] = [];
    items.forEach((item, index) => {
      const last = out[out.length - 1];
      if (last?.name === item.group) last.items.push({ item, index });
      else out.push({ name: item.group, items: [{ item, index }] });
    });
    return out;
  }, [items]);

  function choose(item: Item | undefined) {
    if (!item) return;
    onClose();
    item.run();
  }

  useEffect(() => {
    if (safeActive < 0) return;
    document
      .getElementById(`${listId}-${String(safeActive)}`)
      ?.scrollIntoView({ block: "nearest" });
  }, [safeActive, listId]);

  return (
    <dialog
      ref={dialog}
      className="app-palette"
      aria-label="Command palette"
      onClose={onClose}
      onClick={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div className="app-palette-search">
        <Icon name="search" />
        <input
          ref={input}
          role="combobox"
          aria-expanded="true"
          aria-controls={listId}
          aria-autocomplete="list"
          aria-activedescendant={safeActive >= 0 ? `${listId}-${String(safeActive)}` : undefined}
          aria-label="Search views, boards, documents, nodes and commands"
          placeholder="Search views, boards, documents, nodes and commands"
          value={query}
          onChange={(e) => {
            setQuery(e.target.value);
            setActive(0);
          }}
          onKeyDown={(e) => {
            if (e.key === "ArrowDown")
              setActive((a) => (items.length ? (a + 1) % items.length : 0));
            else if (e.key === "ArrowUp")
              setActive((a) => (items.length ? (a - 1 + items.length) % items.length : 0));
            else if (e.key === "Home") setActive(0);
            else if (e.key === "End") setActive(Math.max(0, items.length - 1));
            else if (e.key === "Enter") choose(items[safeActive]);
            else return;
            e.preventDefault();
          }}
        />
        <kbd className="app-kbd">Esc</kbd>
      </div>
      <div className="app-palette-list" id={listId} role="listbox" aria-label="Results">
        {groups.map((g) => (
          <div key={g.name} role="group" aria-label={g.name}>
            <p className="app-palette-group" aria-hidden="true">
              {g.name}
            </p>
            {g.items.map(({ item, index }) => (
              <div
                key={item.id}
                id={`${listId}-${String(index)}`}
                role="option"
                aria-selected={index === safeActive}
                className="app-palette-item"
                onPointerMove={() => {
                  setActive(index);
                }}
                onClick={() => {
                  choose(item);
                }}
              >
                <Icon name={item.icon} size={16} />
                <span className="app-palette-label">{item.label}</span>
                {item.hint ? <span className="app-palette-hint">{item.hint}</span> : null}
              </div>
            ))}
          </div>
        ))}
        {!items.length ? <p className="app-palette-empty">No results</p> : null}
      </div>
    </dialog>
  );
}

const SHORTCUTS: { group: string; rows: [string, string][] }[] = [
  {
    group: "Everywhere",
    rows: [
      ["Ctrl / or ⌘ /", "Command palette: go to a view, board, document, node or command"],
      ["?", "This list of shortcuts (outside the whiteboard)"],
      ["Tab", "Move between controls; a skip link jumps to the content"],
    ],
  },
  {
    group: "Moving around (whiteboard and graph alike)",
    rows: [
      ["Mouse wheel or trackpad pinch", "Zoom at the pointer"],
      ["Trackpad two-finger swipe", "Move the view in any direction"],
      [
        "Middle-button drag",
        "Move the view (also: drag empty graph space; on the whiteboard Space + drag or the hand tool)",
      ],
      ["Two fingers (touch screens)", "Move and zoom the view"],
      ["Ctrl / ⌘ + = and −", "Zoom in and out"],
      ["Ctrl / ⌘ + 0", "Zoom to 100%"],
      ["Shift + 1", "Fit everything"],
    ],
  },
  {
    group: "Knowledge graph (Tab to the canvas first)",
    rows: [
      ["← → ↑ ↓", "Choose a connected node; without a selection, start at the best-connected one"],
      ["Enter", "Open the chosen node"],
      ["Backspace", "Back to the previous node"],
      ["Esc", "Clear the choice, then the selection"],
    ],
  },
  {
    group: "Whiteboard (Excalidraw)",
    rows: [
      ["?", "Excalidraw's full shortcut list (while the board has focus)"],
      ["Ctrl / ⌘ + K", "Add a link to the selected shape"],
    ],
  },
];

export function ShortcutsDialog(props: { open: boolean; onClose: () => void }) {
  const dialog = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    const el = dialog.current;
    if (!el) return;
    if (props.open && !el.open) el.showModal();
    else if (!props.open && el.open) el.close();
  }, [props.open]);
  return (
    <dialog
      ref={dialog}
      className="app-dialog app-shortcuts"
      aria-labelledby="app-shortcuts-title"
      onClose={props.onClose}
      onClick={(e) => {
        if (e.target === e.currentTarget) props.onClose();
      }}
    >
      <button
        type="button"
        className="app-icon-button app-dialog-close"
        aria-label="Close"
        onClick={props.onClose}
      >
        <Icon name="close" />
      </button>
      <h2 id="app-shortcuts-title">Keyboard shortcuts</h2>
      {SHORTCUTS.map((s) => (
        <section key={s.group}>
          <h3>{s.group}</h3>
          <dl>
            {s.rows.map(([keys, what]) => (
              <div key={keys}>
                <dt>
                  <kbd className="app-kbd">{keys}</kbd>
                </dt>
                <dd>{what}</dd>
              </div>
            ))}
          </dl>
        </section>
      ))}
    </dialog>
  );
}
