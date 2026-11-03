import { useState } from "react";
import type { Board, Surface } from "../shared/types";
import { api } from "./api";

interface Props {
  projectId: string;
  boards: Board[];
  currentId: string | undefined;
  canManage: boolean;
  onSelect: (boardId: string) => void;
  onChanged: () => Promise<void> | void;
}

function nameOf(boards: Board[], id: string): string {
  return boards.find((b) => b.id === id)?.name ?? id;
}

function sourcesLabel(boards: Board[], b: Board): string {
  return b.sourceBoardIds?.length
    ? `← ${b.sourceBoardIds.map((id) => nameOf(boards, id)).join(", ")}`
    : "agent's own";
}

/** Board switcher: grouped list on desktop, dropdown + toolbar on tablet/phone (CSS picks which is visible). */
export function BoardNav({ projectId, boards, currentId, canManage, onSelect, onChanged }: Props) {
  const [showArchived, setShowArchived] = useState(false);
  const [dialog, setDialog] = useState<
    { mode: "create" } | { mode: "rename"; board: Board } | null
  >(null);
  const [menuFor, setMenuFor] = useState<string | null>(null);
  const [error, setError] = useState("");

  const visible = boards.filter((b) => showArchived || !b.archived || b.id === currentId);
  const humans = visible.filter((b) => b.surface === "human");
  const ais = visible.filter((b) => b.surface === "ai");
  const lastHuman = (b: Board): boolean =>
    b.surface === "human" &&
    !b.archived &&
    boards.filter((x) => x.surface === "human" && !x.archived).length <= 1;
  const current = boards.find((b) => b.id === currentId);
  const hasArchived = boards.some((b) => b.archived);

  const setArchived = (b: Board, archived: boolean): void => {
    setError("");
    setMenuFor(null);
    api.patchBoard(b.id, { archived }).then(
      () => onChanged(),
      (e: unknown) => {
        setError(e instanceof Error ? e.message : String(e));
      },
    );
  };

  const menu = (b: Board) => (
    <div className="board-menu" role="menu" data-testid={`board-menu-${b.id}`}>
      <button
        role="menuitem"
        onClick={() => {
          setMenuFor(null);
          setDialog({ mode: "rename", board: b });
        }}
      >
        Rename
      </button>
      {b.archived ? (
        <button
          role="menuitem"
          onClick={() => {
            setArchived(b, false);
          }}
        >
          Restore
        </button>
      ) : (
        <button
          role="menuitem"
          disabled={lastHuman(b)}
          title={lastHuman(b) ? "A project needs at least one human board" : ""}
          onClick={() => {
            setArchived(b, true);
          }}
        >
          Archive
        </button>
      )}
    </div>
  );

  const row = (b: Board) => (
    <li
      key={b.id}
      className={`board-row ${b.id === currentId ? "active" : ""} ${b.archived ? "archived" : ""}`}
    >
      <button
        className="board-pick"
        data-testid={`board-${b.id}`}
        onClick={() => {
          onSelect(b.id);
        }}
      >
        <span className="board-name">{b.name}</span>
        {b.archived && <span className="badge">archived</span>}
        {b.surface === "ai" && <span className="muted board-src">{sourcesLabel(boards, b)}</span>}
      </button>
      {canManage && (
        <span className="board-menu-wrap">
          <button
            className="icon-btn"
            aria-label={`Manage ${b.name}`}
            onClick={() => {
              setMenuFor(menuFor === b.id ? null : b.id);
            }}
          >
            ⋯
          </button>
          {menuFor === b.id && menu(b)}
        </span>
      )}
    </li>
  );

  const group = (title: string, list: Board[]) => (
    <>
      <h3>{title}</h3>
      <ul className="plain">{list.map(row)}</ul>
      {list.length === 0 && <p className="muted">None.</p>}
    </>
  );

  return (
    <div className="board-nav" data-testid="board-nav">
      <div className="board-list">
        {group("Human boards", humans)}
        {group("AI boards", ais)}
        <div className="board-list-foot">
          {canManage && (
            <button
              className="primary"
              data-testid="new-board"
              onClick={() => {
                setDialog({ mode: "create" });
              }}
            >
              + New board
            </button>
          )}
          {hasArchived && (
            <label className="check">
              <input
                type="checkbox"
                checked={showArchived}
                onChange={(e) => {
                  setShowArchived(e.target.checked);
                }}
              />{" "}
              Show archived
            </label>
          )}
        </div>
      </div>
      <div className="board-compact">
        <select
          aria-label="Board"
          data-testid="board-select"
          value={currentId ?? ""}
          onChange={(e) => {
            onSelect(e.target.value);
          }}
        >
          <optgroup label="Human boards">
            {humans.map((b) => (
              <option key={b.id} value={b.id}>
                {b.name}
                {b.archived ? " (archived)" : ""}
              </option>
            ))}
          </optgroup>
          <optgroup label="AI boards">
            {ais.map((b) => (
              <option key={b.id} value={b.id}>
                {b.name}
                {b.archived ? " (archived)" : ""}
              </option>
            ))}
          </optgroup>
        </select>
        {canManage && (
          <button
            data-testid="new-board-compact"
            onClick={() => {
              setDialog({ mode: "create" });
            }}
          >
            + New
          </button>
        )}
        {canManage && current && (
          <span className="board-menu-wrap">
            <button
              className="icon-btn"
              aria-label="Manage this board"
              onClick={() => {
                setMenuFor(menuFor === current.id ? null : current.id);
              }}
            >
              ⋯
            </button>
            {menuFor === current.id && menu(current)}
          </span>
        )}
        {hasArchived && (
          <label className="check">
            <input
              type="checkbox"
              checked={showArchived}
              onChange={(e) => {
                setShowArchived(e.target.checked);
              }}
            />{" "}
            Archived
          </label>
        )}
      </div>
      {error && <p className="error board-error">{error}</p>}
      {dialog && (
        <BoardDialog
          projectId={projectId}
          boards={boards}
          currentId={currentId}
          {...(dialog.mode === "rename" ? { renaming: dialog.board } : {})}
          onClose={() => {
            setDialog(null);
          }}
          onDone={(id) => {
            setDialog(null);
            void Promise.resolve(onChanged()).then(() => {
              if (id) onSelect(id);
            });
          }}
        />
      )}
    </div>
  );
}

interface DialogProps {
  projectId: string;
  boards: Board[];
  currentId: string | undefined;
  renaming?: Board;
  onClose: () => void;
  onDone: (createdId?: string) => void;
}

function BoardDialog({ projectId, boards, currentId, renaming, onClose, onDone }: DialogProps) {
  const [name, setName] = useState(renaming?.name ?? "");
  const [surface, setSurface] = useState<Surface>("human");
  const humans = boards.filter((b) => b.surface === "human" && !b.archived);
  const [sources, setSources] = useState<string[]>(() => {
    const cur = boards.find((b) => b.id === currentId);
    return cur?.surface === "human" && !cur.archived ? [cur.id] : [];
  });
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);

  const submit = (): void => {
    setBusy(true);
    setError("");
    const p = renaming
      ? api.patchBoard(renaming.id, { name }).then(() => undefined)
      : api
          .createBoard(projectId, {
            surface,
            name,
            ...(surface === "ai" ? { sourceBoardIds: sources } : {}),
          })
          .then((b) => b.id);
    p.then(
      (id) => {
        onDone(id);
      },
      (e: unknown) => {
        setBusy(false);
        setError(e instanceof Error ? e.message : String(e));
      },
    );
  };

  return (
    <div className="modal-backdrop" onClick={onClose}>
      <form
        className="modal small"
        role="dialog"
        aria-label={renaming ? "Rename board" : "New board"}
        onClick={(e) => {
          e.stopPropagation();
        }}
        onSubmit={(e) => {
          e.preventDefault();
          if (name.trim()) submit();
        }}
      >
        <div className="modal-head">
          <h2>{renaming ? "Rename board" : "New board"}</h2>
          <button type="button" onClick={onClose} aria-label="Close">
            ×
          </button>
        </div>
        <label className="field">
          Name
          <input
            autoFocus
            data-testid="board-name-input"
            value={name}
            maxLength={60}
            onChange={(e) => {
              setName(e.target.value);
            }}
          />
        </label>
        {!renaming && (
          <>
            <fieldset className="field">
              <legend>Surface</legend>
              <label className="check">
                <input
                  type="radio"
                  name="surface"
                  checked={surface === "human"}
                  onChange={() => {
                    setSurface("human");
                  }}
                />{" "}
                Human board
              </label>
              <label className="check">
                <input
                  type="radio"
                  name="surface"
                  data-testid="surface-ai"
                  checked={surface === "ai"}
                  onChange={() => {
                    setSurface("ai");
                  }}
                />{" "}
                AI board
              </label>
            </fieldset>
            {surface === "ai" && (
              <fieldset className="field">
                <legend>Built from (human boards)</legend>
                {humans.map((b) => (
                  <label key={b.id} className="check">
                    <input
                      type="checkbox"
                      checked={sources.includes(b.id)}
                      onChange={(e) => {
                        setSources(
                          e.target.checked ? [...sources, b.id] : sources.filter((x) => x !== b.id),
                        );
                      }}
                    />{" "}
                    {b.name}
                  </label>
                ))}
              </fieldset>
            )}
          </>
        )}
        {error && <p className="error">{error}</p>}
        <div className="row">
          <span className="grow" />
          <button type="button" onClick={onClose}>
            Cancel
          </button>
          <button
            type="submit"
            className="primary"
            data-testid="board-submit"
            disabled={busy || !name.trim()}
          >
            {renaming ? "Save" : "Create"}
          </button>
        </div>
      </form>
    </div>
  );
}

/** Strip above the canvas: AI counterparts of a human board, or the sources of an AI board. */
export function BoardContext({
  boards,
  board,
  onSelect,
}: {
  boards: Board[];
  board: Board;
  onSelect: (id: string) => void;
}) {
  const link = (b: Board) => (
    <button
      key={b.id}
      className="link"
      onClick={() => {
        onSelect(b.id);
      }}
    >
      {b.name}
    </button>
  );
  let body: React.ReactNode;
  if (board.surface === "human") {
    const ais = boards.filter(
      (b) => b.surface === "ai" && !b.archived && b.sourceBoardIds?.includes(board.id),
    );
    body = ais.length ? (
      <>AI counterpart: {ais.map(link)}</>
    ) : (
      <span className="muted">No AI board built from this yet.</span>
    );
  } else {
    const srcs = (board.sourceBoardIds ?? [])
      .map((id) => boards.find((b) => b.id === id))
      .filter((b): b is Board => b !== undefined);
    body = srcs.length ? (
      <>Built from: {srcs.map(link)}</>
    ) : (
      <span className="muted">Agent's own board (no source boards).</span>
    );
  }
  return (
    <div className="board-context" data-testid="board-context">
      {body}
      {board.archived && <span className="badge">Archived: read only</span>}
    </div>
  );
}
