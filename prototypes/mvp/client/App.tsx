import { useCallback, useEffect, useState } from "react";
import type { Board, PresenceUser, ProjectDetail, Surface, User } from "../shared/types";
import { api, initials } from "./api";
import { BoardContext, BoardNav } from "./BoardNav";
import { BoardView, type AgentItem } from "./BoardView";
import { ActivityPanel, DocsPanel, GraphPanel } from "./graph/index";
import { ShareDialog } from "./ShareDialog";

type Tab = "boards" | "graph" | "docs" | "activity";
const TABS: { id: Tab; label: string }[] = [
  { id: "boards", label: "Boards" },
  { id: "graph", label: "Graph" },
  { id: "docs", label: "Documents" },
  { id: "activity", label: "Activity" },
];

interface Route {
  projectId: string | null;
  tab: Tab;
  boardId?: string;
  /** Old-style #/p/:id/human|ai: redirected to the first board of that surface. */
  legacy?: Surface;
}

function parseHash(): Route {
  const m = /^#\/p\/([^/]+)(?:\/(\w+)(?:\/([^/]+))?)?/.exec(location.hash);
  if (!m?.[1]) return { projectId: null, tab: "boards" };
  const projectId = decodeURIComponent(m[1]);
  if (m[2] === "b" && m[3]) return { projectId, tab: "boards", boardId: decodeURIComponent(m[3]) };
  if (m[2] === "human" || m[2] === "ai") return { projectId, tab: "boards", legacy: m[2] };
  const tab = TABS.find((t) => t.id === m[2])?.id ?? "boards";
  return { projectId, tab };
}

function hashOf(r: Route): string {
  if (!r.projectId) return "#/";
  if (r.tab === "boards")
    return r.boardId ? `#/p/${r.projectId}/b/${r.boardId}` : `#/p/${r.projectId}`;
  return `#/p/${r.projectId}/${r.tab}`;
}

type Go = (r: Route, replace?: boolean) => void;

function useRoute(): [Route, Go] {
  const [route, setRoute] = useState(parseHash);
  useEffect(() => {
    const on = (): void => {
      setRoute(parseHash());
    };
    window.addEventListener("hashchange", on);
    return () => {
      window.removeEventListener("hashchange", on);
    };
  }, []);
  const go = useCallback<Go>((r, replace) => {
    if (replace) location.replace(hashOf(r));
    else location.hash = hashOf(r);
  }, []);
  return [route, go];
}

export function App() {
  const [me, setMe] = useState<User | null | undefined>(undefined);
  const [users, setUsers] = useState<User[]>([]);
  const [chosen, setChosen] = useState(false);
  const [route, go] = useRoute();

  useEffect(() => {
    Promise.all([api.me(), api.users()]).then(
      ([m, u]) => {
        setMe(m.user);
        setUsers(u.users);
        setChosen(m.user !== null || sessionStorageGet("mvp_anon") === "1");
      },
      () => {
        setMe(null);
      },
    );
  }, []);

  const login = (userId: string | null): void => {
    const done = (): void => {
      sessionStorageSet("mvp_anon", userId ? "0" : "1");
      location.hash = "#/";
      location.reload();
    };
    if (userId) void api.login(userId).then(done);
    else void api.logout().then(done);
  };

  if (me === undefined) return <div className="center">Loading…</div>;

  if (!chosen) {
    return (
      <div className="center login">
        <h1>cboard MVP</h1>
        <p className="muted">Pick a demo user (fake login).</p>
        {users.map((u) => (
          <button
            key={u.id}
            className="user-btn"
            onClick={() => {
              login(u.id);
            }}
          >
            <span className="avatar" style={{ background: u.color }}>
              {initials(u.name)}
            </span>
            {u.name}
          </button>
        ))}
        <button
          className="user-btn"
          onClick={() => {
            login(null);
          }}
        >
          Continue anonymously
        </button>
      </div>
    );
  }

  return (
    <div className="app">
      <header className="topbar">
        <a href="#/" className="brand">
          cboard
        </a>
        <span className="grow" />
        <span className="who" data-testid="who">
          {me ? (
            <>
              <span className="avatar sm" style={{ background: me.color }}>
                {initials(me.name)}
              </span>
              {me.name}
            </>
          ) : (
            "Anonymous"
          )}
        </span>
        <select
          aria-label="Switch user"
          value={me?.id ?? "anonymous"}
          onChange={(e) => {
            login(e.target.value === "anonymous" ? null : e.target.value);
          }}
        >
          {users.map((u) => (
            <option key={u.id} value={u.id}>
              {u.name}
            </option>
          ))}
          <option value="anonymous">Anonymous</option>
        </select>
      </header>
      {route.projectId ? (
        <ProjectPage key={route.projectId} id={route.projectId} route={route} go={go} />
      ) : (
        <ProjectList />
      )}
    </div>
  );
}

function sessionStorageGet(k: string): string | null {
  try {
    return sessionStorage.getItem(k);
  } catch {
    return null;
  }
}
function sessionStorageSet(k: string, v: string): void {
  try {
    sessionStorage.setItem(k, v);
  } catch {
    /* storage unavailable */
  }
}

function VisBadge({ v }: { v: string }) {
  return <span className={`badge ${v}`}>{v}</span>;
}

function ProjectList() {
  const [projects, setProjects] = useState<ProjectDetail[] | null>(null);
  useEffect(() => {
    void api.projects().then((r) => {
      setProjects(r.projects);
    });
  }, []);
  return (
    <main className="page">
      <h1>Projects</h1>
      {projects === null && <p className="muted">Loading…</p>}
      {projects?.length === 0 && <p className="muted">No visible projects.</p>}
      <ul className="cards">
        {projects?.map((d) => (
          <li key={d.project.id}>
            <a
              className="card"
              href={`#/p/${d.project.id}`}
              data-testid={`project-${d.project.id}`}
            >
              <strong>{d.project.name}</strong>
              <span>{d.project.description}</span>
              <span className="row">
                <VisBadge v={d.project.visibility} />
                <span className="badge role">{d.role ?? "no role (public)"}</span>
              </span>
            </a>
          </li>
        ))}
      </ul>
    </main>
  );
}

function ProjectPage({ id, route, go }: { id: string; route: Route; go: Go }) {
  const tab = route.tab;
  const [detail, setDetail] = useState<ProjectDetail | null>(null);
  const [error, setError] = useState("");
  const [share, setShare] = useState(false);
  const [sheetOpen, setSheetOpen] = useState(false);
  const [users, setUsers] = useState<PresenceUser[]>([]);
  const [you, setYou] = useState<PresenceUser | null>(null);
  const [agentItems, setAgentItems] = useState<AgentItem[]>([]);
  const [readOnly, setReadOnly] = useState(true);

  const refresh = useCallback(async (): Promise<void> => {
    try {
      const d = await api.project(id);
      // Keep the same object when nothing changed so polling does not re-render the page.
      setDetail((prev) => (prev && JSON.stringify(prev) === JSON.stringify(d) ? prev : d));
    } catch (e: unknown) {
      setError((prev) => prev || (e instanceof Error ? e.message : String(e)));
    }
  }, [id]);

  useEffect(() => {
    void refresh();
    // Boards created, renamed or archived by others reach open clients through this poll.
    const t = window.setInterval(() => {
      void refresh();
    }, 5000);
    return () => {
      window.clearInterval(t);
    };
  }, [refresh]);

  const boardTab = tab === "boards";
  const board = detail && boardTab ? detail.boards.find((b) => b.id === route.boardId) : undefined;
  const boardId = board?.id;

  // Old-style or board-less URLs land on the first board.
  useEffect(() => {
    if (!detail || !boardTab || route.boardId) return;
    const first = (surface: Surface): Board | undefined =>
      detail.boards.find((b) => b.surface === surface && !b.archived);
    const target = first(route.legacy ?? "human") ?? first("human");
    if (target) go({ projectId: id, tab: "boards", boardId: target.id }, true);
  }, [detail, boardTab, route.boardId, route.legacy, id, go]);
  const onPresence = useCallback((u: PresenceUser[], y: PresenceUser | null) => {
    if (y) setYou(y);
    else setUsers(u);
  }, []);
  const onItems = useCallback((items: AgentItem[]) => {
    setAgentItems(items);
  }, []);

  useEffect(() => {
    setAgentItems([]);
    setUsers([]);
  }, [tab, boardId]);

  const selectBoard = useCallback(
    (bid: string) => {
      go({ projectId: id, tab: "boards", boardId: bid });
    },
    [go, id],
  );

  if (error) {
    return (
      <main className="page">
        <p className="error">{error}</p>
        <a href="#/">Back to projects</a>
      </main>
    );
  }
  if (!detail) return <div className="center">Loading…</div>;

  return (
    <div className={`project tab-${tab}`}>
      <div className="project-head">
        <a href="#/" className="back" aria-label="Projects">
          ‹
        </a>
        <h1 data-testid="project-title">{detail.project.name}</h1>
        <VisBadge v={detail.project.visibility} />
        <span className="grow" />
        <div className="avatars" data-testid="presence">
          {users.map((u) => (
            <span
              key={u.connId}
              className="avatar sm"
              title={u.name}
              style={{ background: u.color }}
            >
              {u.kind === "anonymous" ? "?" : initials(u.name)}
            </span>
          ))}
        </div>
        {detail.canShare && (
          <button
            onClick={() => {
              setShare(true);
            }}
          >
            Share
          </button>
        )}
      </div>
      <nav className="tabs" aria-label="Project sections">
        {TABS.map((t) => (
          <button
            key={t.id}
            className={t.id === tab ? "active" : ""}
            onClick={() => {
              go({
                projectId: id,
                tab: t.id,
                ...(t.id === "boards" && boardId ? { boardId } : {}),
              });
            }}
          >
            {t.label}
          </button>
        ))}
      </nav>
      <div className="project-body">
        <section className="main">
          {boardTab && (
            <div className="boards-tab">
              <BoardNav
                projectId={id}
                boards={detail.boards}
                currentId={boardId}
                canManage={detail.canEdit}
                onSelect={selectBoard}
                onChanged={refresh}
              />
              <div className="board-area">
                {board ? (
                  <>
                    <BoardContext boards={detail.boards} board={board} onSelect={selectBoard} />
                    <div className="board-canvas">
                      <BoardView
                        key={board.id}
                        boardId={board.id}
                        onPresence={onPresence}
                        onAgentItems={onItems}
                        onReadOnly={setReadOnly}
                      />
                    </div>
                  </>
                ) : (
                  route.boardId && (
                    <p className="error pad" data-testid="board-missing">
                      Board not found.
                    </p>
                  )
                )}
              </div>
            </div>
          )}
          {tab === "graph" && <GraphPanel projectId={id} />}
          {tab === "docs" && <DocsPanel projectId={id} />}
          {tab === "activity" && <ActivityPanel projectId={id} />}
        </section>
        <aside className={`side ${sheetOpen ? "open" : ""}`} data-testid="side-panel">
          <button
            className="sheet-handle"
            onClick={() => {
              setSheetOpen(!sheetOpen);
            }}
          >
            {sheetOpen ? "Hide details" : "Details"}
          </button>
          <div className="side-body">
            <h3>Project</h3>
            <p>{detail.project.description}</p>
            <p>
              Your role: <strong>{detail.role ?? "none (public viewer)"}</strong>
              {boardTab && board && <> · {readOnly ? "view only" : "can edit"}</>}
            </p>
            {board && (
              <p>
                Board: <strong>{board.name}</strong>
              </p>
            )}
            <h3>Members</h3>
            <ul className="plain">
              {detail.members.map((m) => (
                <li key={m.userId}>
                  {m.name} <span className="badge role">{m.role}</span>
                </li>
              ))}
            </ul>
            {boardTab && (
              <>
                <h3>Here now</h3>
                <ul className="plain">
                  {users.map((u) => (
                    <li key={u.connId}>
                      <span className="dot" style={{ background: u.color }} /> {u.name}
                      {u.connId === you?.connId ? " (you)" : ""}
                    </li>
                  ))}
                </ul>
                <h3 data-testid="agent-count">AI-made: {agentItems.length} elements</h3>
                <ul className="plain agent-list">
                  {agentItems.map((a) => (
                    <li key={a.id}>
                      <strong>{a.label}</strong> <span className="muted">({a.type})</span>
                      {a.derivedFrom.length > 0 && (
                        <div className="muted">
                          derived from{" "}
                          {a.derivedFrom
                            .map((d) => `${d.elementId}@v${String(d.version)}`)
                            .join(", ")}
                        </div>
                      )}
                    </li>
                  ))}
                  {agentItems.length === 0 && <li className="muted">None on this board.</li>}
                </ul>
              </>
            )}
          </div>
        </aside>
      </div>
      {share && (
        <ShareDialog
          detail={detail}
          onChange={setDetail}
          onClose={() => {
            setShare(false);
          }}
        />
      )}
    </div>
  );
}
