import { BoardList, LIMITS, projectBoardsPath, type BoardSummary } from "@cboard/board-protocol";
import { lazy, Suspense, useCallback, useEffect, useMemo, useState } from "react";
import { ApiClient } from "../lib/http.js";
import { boardsHref, parseBoardRoute, type BoardRoute } from "./route.js";
import type { SyncStatus } from "./sync.js";
import "./boards.css";

// Excalidraw is large; only board routes load it.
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

const surfaceLabel = (b: BoardSummary) => (b.surface === "ai" ? "AI board" : "Human board");

const connectionLabel: Record<SyncStatus["connection"], string> = {
  connecting: "Connecting…",
  open: "Live",
  reconnecting: "Reconnecting…",
  closed: "Disconnected",
};

export function BoardsPage(props: { initial: BoardRoute }) {
  const api = useMemo(() => new ApiClient(), []);
  const [route, setRoute] = useState<BoardRoute>(props.initial);
  const [load, setLoad] = useState<Load>({ state: "loading" });
  const [title, setTitle] = useState<string | null>(null);
  const [signedIn, setSignedIn] = useState<boolean | null>(null);
  const [status, setStatus] = useState<SyncStatus | null>(null);
  // Phone layout only: which of the two full-screen views is showing.
  const [phoneView, setPhoneView] = useState<"boards" | "board">("board");
  const { projectId } = route;

  useEffect(() => {
    const onPop = () => {
      const next = parseBoardRoute(location.pathname);
      if (next) setRoute(next);
    };
    window.addEventListener("popstate", onPop);
    return () => {
      window.removeEventListener("popstate", onPop);
    };
  }, []);

  useEffect(() => {
    let live = true;
    setLoad({ state: "loading" });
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
    fetch("/v1/graph/projects", { credentials: "same-origin" })
      .then((r) =>
        r.ok ? (r.json() as Promise<{ projects?: { id: string; title: string }[] }>) : null,
      )
      .then((data) => {
        const match = data?.projects?.find((p) => p.id === projectId);
        if (live) setTitle(match?.title ?? null);
      })
      .catch(() => {});
    api.session().then(
      (session) => {
        if (live) setSignedIn(session !== null);
      },
      () => {
        if (live) setSignedIn(false);
      },
    );
    return () => {
      live = false;
    };
  }, [api, projectId]);

  const boards = load.state === "ready" ? load.boards : [];
  const current = boards.find((b) => b.id === route.boardId) ?? null;

  // `/projects/{id}/boards` opens the first board (human boards first).
  useEffect(() => {
    if (load.state !== "ready" || route.boardId !== null) return;
    const first = load.boards.find((b) => b.surface === "human") ?? load.boards[0] ?? null;
    if (!first) return;
    history.replaceState(null, "", boardsHref(projectId, first.id));
    setRoute({ projectId, boardId: first.id });
  }, [load, route.boardId, projectId]);

  const open = useCallback(
    (boardId: string) => {
      setPhoneView("board");
      if (boardId === route.boardId) return;
      history.pushState(null, "", boardsHref(projectId, boardId));
      setStatus(null);
      setRoute({ projectId, boardId });
    },
    [projectId, route.boardId],
  );

  const csrf = useCallback(() => api.csrf, [api]);
  const names = new Map(boards.map((b) => [b.id, b.name]));
  const mode = status?.mode ?? current?.mode ?? "read";
  const tooMany = (status?.elementCount ?? 0) > LIMITS.elementWarningCount;

  return (
    <div className="boards-page" data-phone-view={phoneView}>
      <header className="boards-header">
        <a className="boards-brand" href="/">
          cboard
        </a>
        <h1 className="boards-title">
          {title ?? "Project"}
          <span className="boards-title-sub">{current ? ` / ${current.name}` : " / Boards"}</span>
        </h1>
        <div className="boards-phone-tabs" role="group" aria-label="View">
          <button
            type="button"
            aria-pressed={phoneView === "boards"}
            onClick={() => {
              setPhoneView("boards");
            }}
          >
            Boards
          </button>
          <button
            type="button"
            aria-pressed={phoneView === "board"}
            onClick={() => {
              setPhoneView("board");
            }}
          >
            Board
          </button>
        </div>
        <a className="boards-graph-link" href="/">
          Graph
        </a>
      </header>
      <div className="boards-body">
        <aside className="boards-panel" aria-label="Board switcher and status">
          <nav aria-label="Boards">
            <h2 className="boards-panel-heading">Boards</h2>
            {load.state === "loading" ? <p className="boards-muted">Loading boards…</p> : null}
            {load.state === "error" ? (
              <p role="alert" className="boards-error">
                {load.message}
              </p>
            ) : null}
            {load.state === "ready" && boards.length === 0 ? (
              <p className="boards-muted">This project has no boards yet.</p>
            ) : null}
            <ul className="boards-list">
              {boards.map((b) => (
                <li key={b.id}>
                  <a
                    href={boardsHref(projectId, b.id)}
                    aria-current={b.id === route.boardId ? "page" : undefined}
                    className="boards-link"
                    data-surface={b.surface}
                    onClick={(e) => {
                      if (e.metaKey || e.ctrlKey || e.shiftKey || e.button !== 0) return;
                      e.preventDefault();
                      open(b.id);
                    }}
                  >
                    <span className="boards-link-name">{b.name}</span>
                    <span className="boards-badge">{surfaceLabel(b)}</span>
                    {b.mode === "read" ? <span className="boards-badge">View only</span> : null}
                  </a>
                  {b.surface === "ai" ? (
                    <p className="boards-sources">
                      {b.sourceBoardIds && b.sourceBoardIds.length > 0
                        ? `Sources: ${b.sourceBoardIds.map((id) => names.get(id) ?? "unavailable board").join(", ")}`
                        : "No source boards"}
                    </p>
                  ) : null}
                </li>
              ))}
            </ul>
          </nav>
          <section className="boards-status" aria-label="Board status">
            <p>
              <span className="boards-status-label">Connection:</span>{" "}
              <span data-testid="connection">
                {status ? connectionLabel[status.connection] : "Not connected"}
              </span>
            </p>
            <p>
              <span className="boards-status-label">Access:</span>{" "}
              <span data-testid="access-mode">{mode === "edit" ? "Can edit" : "View only"}</span>
            </p>
            <p>
              <span className="boards-status-label">Others here:</span>{" "}
              <span data-testid="peer-count">{status?.peers.length ?? 0}</span>
            </p>
            {signedIn === false ? (
              <p className="boards-muted">
                Viewing as a guest. <a href="/">Sign in</a> to edit boards you are a member of.
              </p>
            ) : null}
          </section>
        </aside>
        <main className="boards-stage" aria-label="Board">
          <div className="boards-notices">
            {mode === "read" && current ? (
              <p className="boards-notice" role="status">
                View only: you can look around but not change this board.
              </p>
            ) : null}
            {tooMany ? (
              <p className="boards-notice boards-warning" role="status" data-testid="size-warning">
                This board has {status?.elementCount.toLocaleString("en")} elements. Boards with
                more than {LIMITS.elementWarningCount.toLocaleString("en")} elements may become
                slow; consider splitting it.
              </p>
            ) : null}
            {status?.error ? (
              <p className="boards-notice boards-error" role="alert">
                {status.error}
              </p>
            ) : null}
          </div>
          {current ? (
            <Suspense fallback={<p className="boards-muted">Loading board…</p>}>
              <BoardCanvas
                key={current.id}
                boardId={current.id}
                initialMode={current.mode}
                csrf={csrf}
                onStatus={setStatus}
              />
            </Suspense>
          ) : load.state === "ready" && route.boardId !== null ? (
            <p role="alert" className="boards-error">
              This board does not exist or was archived.
            </p>
          ) : null}
        </main>
      </div>
    </div>
  );
}
