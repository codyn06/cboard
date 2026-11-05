import { BoardList, LIMITS, projectBoardsPath, type BoardSummary } from "@cboard/board-protocol";
import { lazy, Suspense, useCallback, useEffect, useState } from "react";
import type { ApiClient } from "../lib/http.js";
import { Icon } from "../shell/Icon.js";
import { hrefFor, linkClick, navigate, to } from "../shell/route.js";
import type { SyncStatus } from "./sync.js";
import "./boards.css";

// Excalidraw is large; it loads with the first board shown.
const BoardCanvas = lazy(() => import("./BoardCanvas.js"));

type Load =
  | { state: "loading" }
  | { state: "error"; message: string }
  | { state: "ready"; boards: BoardSummary[] };

async function loadBoards(projectId: string): Promise<BoardSummary[]> {
  const response = await fetch(projectBoardsPath(projectId), { credentials: "same-origin" });
  if (response.status === 401) throw new Error("Sign in to see this project's boards.");
  if (response.status === 403 || response.status === 404)
    throw new Error("This project does not exist or you do not have access to it.");
  if (!response.ok) throw new Error(`Boards could not be loaded (${String(response.status)}).`);
  const parsed = BoardList.safeParse(await response.json());
  if (!parsed.success) throw new Error("The server sent an unexpected board list.");
  return parsed.data.boards;
}

const PHONE = "(max-width: 699px)";
const isPhone = () => window.matchMedia(PHONE).matches;

const connectionLabel: Record<SyncStatus["connection"], string> = {
  connecting: "Connecting…",
  open: "Live",
  reconnecting: "Reconnecting…",
  closed: "Disconnected",
};
const connectionTone: Record<SyncStatus["connection"], string> = {
  connecting: "amber",
  open: "green",
  reconnecting: "amber",
  closed: "red",
};

function SurfacePill({ board }: { board: BoardSummary }) {
  return board.surface === "ai" ? (
    <span className="app-pill" data-tone="accent">
      AI board
    </span>
  ) : (
    <span className="app-pill" data-tone="blue">
      Human board
    </span>
  );
}

/**
 * Whiteboards of one project: a board list (a side panel on wider screens, a full-screen list
 * on phones) and the selected board's canvas with its live status.
 */
export function BoardsView(props: {
  api: ApiClient;
  projectId: string;
  boardId: string | null;
  signedIn: boolean | null;
  onCrumb: (crumb: string | null) => void;
  onSignIn: () => void;
}) {
  const { api, projectId, boardId, onCrumb } = props;
  const [load, setLoad] = useState<Load>({ state: "loading" });
  const [status, setStatus] = useState<SyncStatus | null>(null);
  // Wider screens start with the list open beside the board; phones start on the board.
  const [listOpen, setListOpen] = useState(() => !isPhone());

  useEffect(() => {
    let live = true;
    loadBoards(projectId).then(
      (boards) => {
        if (live) setLoad({ state: "ready", boards });
      },
      (error: unknown) => {
        if (live)
          setLoad({
            state: "error",
            message: error instanceof Error ? error.message : String(error),
          });
      },
    );
    return () => {
      live = false;
    };
  }, [projectId]);

  const boards = load.state === "ready" ? load.boards : [];
  const current = boards.find((b) => b.id === boardId) ?? null;

  // `/projects/{id}/boards` opens the first board (human boards first).
  useEffect(() => {
    if (load.state !== "ready" || boardId !== null) return;
    const first = load.boards.find((b) => b.surface === "human") ?? load.boards[0];
    if (first) navigate(to(projectId, "boards", { boardId: first.id }), { replace: true });
  }, [load, boardId, projectId]);

  useEffect(() => {
    onCrumb(current?.name ?? null);
  }, [current, onCrumb]);
  useEffect(() => {
    setStatus(null);
  }, [boardId]);

  const opened = useCallback(() => {
    if (isPhone()) setListOpen(false);
  }, []);

  const csrf = useCallback(() => api.csrf, [api]);
  const names = new Map(boards.map((b) => [b.id, b.name]));
  const mode = status?.mode ?? current?.mode ?? "read";
  const tooMany = (status?.elementCount ?? 0) > LIMITS.elementWarningCount;
  const sources = (b: BoardSummary) =>
    b.sourceBoardIds && b.sourceBoardIds.length > 0
      ? `Sources: ${b.sourceBoardIds.map((id) => names.get(id) ?? "unavailable board").join(", ")}`
      : "No source boards";

  return (
    <div className="boards-view" data-list={listOpen ? "open" : "closed"}>
      <aside className="boards-panel" aria-label="Board list" hidden={!listOpen}>
        <nav aria-label="Boards">
          <h2 className="app-eyebrow boards-panel-heading">Whiteboards</h2>
          {load.state === "loading" ? <p className="app-muted">Loading boards…</p> : null}
          {load.state === "error" ? (
            <p role="alert" className="app-error">
              {load.message}
            </p>
          ) : null}
          {load.state === "ready" && boards.length === 0 ? (
            <p className="app-muted">This project has no boards yet.</p>
          ) : null}
          <ul className="boards-list">
            {boards.map((b) => {
              const target = to(projectId, "boards", { boardId: b.id });
              return (
                // The whole card is clickable (the link stretches over it), but the link's
                // name is just the board name; the rest describes it.
                <li
                  key={b.id}
                  className="boards-card"
                  data-surface={b.surface}
                  data-current={b.id === boardId}
                >
                  <a
                    href={hrefFor(target)}
                    aria-current={b.id === boardId ? "page" : undefined}
                    aria-describedby={`board-meta-${b.id}`}
                    className="boards-link"
                    data-surface={b.surface}
                    onClick={(e) => {
                      linkClick(target)(e);
                      if (e.defaultPrevented) opened();
                    }}
                  >
                    {b.name}
                  </a>
                  <span className="boards-card-meta" id={`board-meta-${b.id}`}>
                    <span className="boards-link-meta">
                      <SurfacePill board={b} />
                      {b.mode === "read" ? <span className="app-pill">View only</span> : null}
                    </span>
                    {b.surface === "ai" ? (
                      <span className="boards-sources">{sources(b)}</span>
                    ) : null}
                  </span>
                </li>
              );
            })}
          </ul>
        </nav>
        {props.signedIn === false ? (
          <p className="boards-guest">
            Viewing as a guest.{" "}
            <button type="button" className="boards-text-button" onClick={props.onSignIn}>
              Sign in
            </button>{" "}
            to edit boards you are a member of.
          </p>
        ) : null}
      </aside>

      <section className="boards-stage" aria-label="Board">
        <div className="boards-bar">
          <button
            type="button"
            className="app-button app-button-s boards-list-toggle"
            aria-expanded={listOpen}
            onClick={() => {
              setListOpen((open) => !open);
            }}
          >
            <Icon name="boards" size={16} />
            Boards
          </button>
          {current ? (
            <>
              <SurfacePill board={current} />
              <span className="boards-bar-name">{current.name}</span>
            </>
          ) : null}
          <span className="boards-bar-status" aria-label="Board status">
            <span
              className="app-pill"
              data-tone={status ? connectionTone[status.connection] : undefined}
            >
              <span className="boards-dot" aria-hidden="true" />
              <span data-testid="connection">
                {status ? connectionLabel[status.connection] : "Not connected"}
              </span>
            </span>
            <span className="app-pill" data-tone={mode === "edit" ? "accent" : undefined}>
              <span data-testid="access-mode">{mode === "edit" ? "Can edit" : "View only"}</span>
            </span>
            <span className="app-pill" title="Other people on this board">
              <span data-testid="peer-count">{status?.peers.length ?? 0}</span>
              <span className="boards-peers-label">others</span>
            </span>
          </span>
        </div>
        {current?.surface === "ai" ? (
          <p className="boards-notice boards-source-note">
            {sources(current)} · agent updates are explicit, never auto-synced
          </p>
        ) : null}
        <div className="boards-notices">
          {mode === "read" && current ? (
            <p className="boards-notice" role="status">
              View only: you can look around but not change this board.
            </p>
          ) : null}
          {tooMany ? (
            <p className="boards-notice boards-warning" role="status" data-testid="size-warning">
              This board has {status?.elementCount.toLocaleString("en")} elements. Boards with more
              than {LIMITS.elementWarningCount.toLocaleString("en")} elements may become slow;
              consider splitting it.
            </p>
          ) : null}
          {status?.error ? (
            <p className="boards-notice boards-error" role="alert">
              {status.error}
            </p>
          ) : null}
        </div>
        {current ? (
          <Suspense fallback={<p className="app-muted app-pad">Loading board…</p>}>
            <BoardCanvas
              key={current.id}
              boardId={current.id}
              initialMode={current.mode}
              csrf={csrf}
              onStatus={setStatus}
            />
          </Suspense>
        ) : load.state === "ready" && boardId !== null ? (
          <p role="alert" className="app-error app-pad">
            This board does not exist or was archived.
          </p>
        ) : load.state === "error" ? (
          <p className="app-muted app-pad">{load.message}</p>
        ) : null}
      </section>
    </div>
  );
}
