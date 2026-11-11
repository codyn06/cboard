import { lazy, Suspense, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { ApiClient, type AuthConfig, type Session } from "../lib/http.js";
import { MembersDialog } from "./MembersDialog.js";
import { NewProjectDialog } from "./NewProjectDialog.js";
import { TokensDialog } from "./TokensDialog.js";
import { SignIn } from "./SignIn.js";
import { DocumentsView } from "../docs/DocumentsView.js";
import { GraphView } from "../graph/GraphView.js";
import { CommandPalette, ShortcutsDialog } from "./CommandPalette.js";
import { Icon, type IconName } from "./Icon.js";
import { DOC_LABEL, hrefFor, linkClick, navigate, to, useRoute, type Surface } from "./route.js";
import "./tokens.css";
import "./shell.css";

// Excalidraw is large; only the whiteboards view loads it.
const BoardsView = lazy(() =>
  import("../boards/BoardsView.js").then((m) => ({ default: m.BoardsView })),
);

export interface Project {
  id: string;
  title: string;
  visibility: string;
  readContext: boolean;
}

type Projects =
  | { state: "loading" }
  | { state: "error"; message: string }
  | { state: "ready"; projects: Project[] };

const SURFACES: { surface: Surface; label: string; short: string; icon: IconName }[] = [
  { surface: "boards", label: "Whiteboards", short: "Boards", icon: "boards" },
  { surface: "graph", label: "Knowledge graph", short: "Graph", icon: "graph" },
  { surface: "docs", label: "Document views", short: "Documents", icon: "doc" },
];

const message = (e: unknown) => (e instanceof Error ? e.message : String(e));

/** A control the design shows whose feature does not exist yet (owner decision 2026-11-04). */
function Soon({ icon, label }: { icon: IconName; label: string }) {
  return (
    <button type="button" className="app-nav-item" disabled title={`${label}: coming later`}>
      <Icon name={icon} />
      <span className="app-nav-label">{label}</span>
      <span className="app-soon">Soon</span>
    </button>
  );
}

export function AppShell() {
  const api = useMemo(() => new ApiClient(), []);
  const route = useRoute();
  const [projects, setProjects] = useState<Projects>({ state: "loading" });
  const [session, setSession] = useState<Session | null | undefined>(undefined);
  const [menuOpen, setMenuOpen] = useState(false);
  const [crumb, setCrumb] = useState<string | null>(null);
  const [paletteOpen, setPaletteOpen] = useState(false);
  const [shortcutsOpen, setShortcutsOpen] = useState(false);
  const [membersOpen, setMembersOpen] = useState(false);
  const [tokensOpen, setTokensOpen] = useState(false);
  const [newProjectOpen, setNewProjectOpen] = useState(false);
  const [authConfig, setAuthConfig] = useState<AuthConfig | null | undefined>(undefined);
  const loginDialog = useRef<HTMLDialogElement>(null);
  const menuButton = useRef<HTMLButtonElement>(null);
  const sidebar = useRef<HTMLElement>(null);

  const refresh = useCallback(() => {
    api.listProjects().then(
      (list) => {
        setProjects({ state: "ready", projects: list });
      },
      (e: unknown) => {
        setProjects({ state: "error", message: message(e) });
      },
    );
    api.session().then(setSession, () => {
      setSession(null);
    });
  }, [api]);
  useEffect(refresh, [refresh]);
  useEffect(() => {
    api.authConfig().then(setAuthConfig, () => {
      setAuthConfig(null);
    });
  }, [api]);

  // `/` (or any unknown path) opens the graph of the first visible project.
  const list = projects.state === "ready" ? projects.projects : [];
  useEffect(() => {
    if (route.projectId === null && list[0]) navigate(to(list[0].id, "graph"), { replace: true });
  }, [route.projectId, list]);

  // Each navigation closes the phone/tablet menu and clears the view's breadcrumb.
  const where = `${route.projectId ?? ""}/${route.surface}`;
  useEffect(() => {
    setMenuOpen(false);
    setCrumb(null);
  }, [where]);
  useEffect(() => {
    if (!menuOpen) return;
    sidebar.current?.querySelector<HTMLElement>(".app-menu-close")?.focus();
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      setMenuOpen(false);
      menuButton.current?.focus();
    };
    window.addEventListener("keydown", onKey);
    return () => {
      window.removeEventListener("keydown", onKey);
    };
  }, [menuOpen]);

  // Ctrl/Cmd+/ opens the palette everywhere (captured before Excalidraw sees it); "?" opens the
  // shortcut list unless the person is typing or the whiteboard (which has its own "?") has
  // focus.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && !e.altKey && e.key === "/") {
        e.preventDefault();
        e.stopPropagation();
        setPaletteOpen((open) => !open);
        return;
      }
      if (e.key !== "?" || e.ctrlKey || e.metaKey || e.altKey) return;
      const target = e.target instanceof HTMLElement ? e.target : null;
      if (
        target?.closest("input, textarea, select, [contenteditable], .excalidraw, dialog") ||
        document.querySelector("dialog[open]")
      )
        return;
      e.preventDefault();
      setShortcutsOpen(true);
    };
    window.addEventListener("keydown", onKey, { capture: true });
    return () => {
      window.removeEventListener("keydown", onKey, { capture: true });
    };
  }, []);

  const project = list.find((p) => p.id === route.projectId) ?? null;
  const projectId = route.projectId;
  const current = SURFACES.find((s) => s.surface === route.surface) ?? SURFACES[1];
  const viewLabel = route.surface === "docs" ? DOC_LABEL[route.doc] : current?.label;
  // Views remount when the project or the signed-in person changes, so they reload with the
  // right permissions.
  const viewKey = `${projectId ?? ""}:${session?.principal_id ?? "guest"}`;

  const signOut = () => {
    void api.logout().then(refresh);
  };

  return (
    <div className="app" data-surface={route.surface} data-menu={menuOpen ? "open" : "closed"}>
      <a className="app-skip" href="#app-content">
        Skip to content
      </a>
      <aside ref={sidebar} className="app-sidebar" aria-label="Main menu" id="app-sidebar">
        <div className="app-brand-row">
          <a className="app-brand" href="/" onClick={linkClick(to(list[0]?.id ?? "", "graph"))}>
            <span className="app-logo" aria-hidden="true">
              c
            </span>
            cboard
          </a>
          <button
            type="button"
            className="app-icon-button app-menu-close"
            aria-label="Close menu"
            onClick={() => {
              setMenuOpen(false);
              menuButton.current?.focus();
            }}
          >
            <Icon name="close" />
          </button>
        </div>
        <button type="button" className="app-workspace" disabled title="Workspaces: coming later">
          <span>Personal workspace</span>
          <span className="app-soon">Soon</span>
        </button>

        <label className="app-section" htmlFor="app-project">
          Project
        </label>
        <select
          id="app-project"
          className="app-select"
          value={projectId ?? ""}
          onChange={(e) => {
            navigate(to(e.target.value, route.surface));
          }}
        >
          <option value="" disabled>
            {projects.state === "loading" ? "Loading projects…" : "Select a project"}
          </option>
          {projectId && !project && projects.state === "ready" ? (
            <option value={projectId}>Unavailable project</option>
          ) : null}
          {list.map((p) => (
            <option key={p.id} value={p.id}>
              {p.title}
            </option>
          ))}
        </select>
        {session ? (
          <button
            type="button"
            className="app-button app-new-project"
            aria-haspopup="dialog"
            onClick={() => {
              setNewProjectOpen(true);
            }}
          >
            <Icon name="projects" />
            New project
          </button>
        ) : null}

        <nav aria-label="Views" className="app-nav">
          {SURFACES.map((s) => (
            <a
              key={s.surface}
              className="app-nav-item"
              href={projectId ? hrefFor(to(projectId, s.surface)) : "/"}
              onClick={projectId ? linkClick(to(projectId, s.surface)) : undefined}
              aria-current={route.surface === s.surface && projectId ? "page" : undefined}
            >
              <Icon name={s.icon} />
              <span className="app-nav-label">{s.label}</span>
            </a>
          ))}
        </nav>

        <p className="app-section">Workspace</p>
        <div className="app-nav">
          <Soon icon="projects" label="Projects" />
          <Soon icon="agents" label="Connected agents" />
        </div>

        <div className="app-sidebar-foot">
          <Soon icon="settings" label="Settings" />
          <div className="app-account">
            {session ? (
              <>
                <span className="app-avatar" aria-hidden="true">
                  {(session.email ?? session.principal_id).slice(0, 2).toUpperCase()}
                </span>
                <span className="app-account-text">
                  <span>Signed in</span>
                  <span className="app-muted" title={session.email ?? session.principal_id}>
                    {session.email ?? `${session.principal_id.slice(0, 8)}…`}
                  </span>
                </span>
                <button type="button" className="app-button app-button-s" onClick={signOut}>
                  Sign out
                </button>
              </>
            ) : session === null ? (
              <>
                <span className="app-account-text">
                  <span>Guest</span>
                  <span className="app-muted">Public projects only</span>
                </span>
                <button
                  type="button"
                  className="app-button app-button-s"
                  onClick={() => loginDialog.current?.showModal()}
                >
                  Sign in
                </button>
              </>
            ) : null}
          </div>
          <a className="app-legacy-link" href="/legacy">
            Evidence workspace (legacy)
          </a>
        </div>
      </aside>
      <button
        type="button"
        className="app-scrim"
        aria-hidden="true"
        tabIndex={-1}
        onClick={() => {
          setMenuOpen(false);
        }}
      />

      <div className="app-main">
        <header className="app-topbar">
          <button
            ref={menuButton}
            type="button"
            className="app-icon-button app-menu-open"
            aria-label="Open menu"
            aria-expanded={menuOpen}
            aria-controls="app-sidebar"
            onClick={() => {
              setMenuOpen(true);
            }}
          >
            <Icon name="menu" />
          </button>
          <div className="app-crumbs">
            <h1 className="app-title">{project?.title ?? (projectId ? "Project" : "cboard")}</h1>
            {projectId ? (
              <span className="app-crumb">
                <span aria-hidden="true">/</span> {crumb ?? viewLabel}
              </span>
            ) : null}
            {project ? (
              <span className="app-pill" data-tone={project.visibility}>
                {project.visibility === "public" ? "Public" : "Private"}
              </span>
            ) : null}
          </div>
          <button
            type="button"
            className="app-button app-jump"
            aria-keyshortcuts="Control+/ Meta+/"
            aria-label="Search or jump to (Ctrl /)"
            onClick={() => {
              setPaletteOpen(true);
            }}
          >
            <Icon name="search" />
            <span className="app-jump-label">Search or jump to…</span>
            <kbd className="app-kbd app-jump-kbd">Ctrl /</kbd>
          </button>
          {authConfig && session && project ? (
            <button
              type="button"
              className="app-button app-share"
              aria-haspopup="dialog"
              onClick={() => {
                setMembersOpen(true);
              }}
            >
              <Icon name="share" />
              <span className="app-share-label">Share project</span>
            </button>
          ) : (
            <button
              type="button"
              className="app-button app-share"
              disabled
              title={
                authConfig === null
                  ? "Sharing: needs Supabase sign-in on this server"
                  : "Sign in and open a project to share it"
              }
            >
              <Icon name="share" />
              <span className="app-share-label">Share project</span>
            </button>
          )}
          {session && project ? (
            <button
              type="button"
              className="app-button app-share"
              aria-haspopup="dialog"
              aria-label="Agent tokens"
              onClick={() => {
                setTokensOpen(true);
              }}
            >
              <Icon name="agents" />
              <span className="app-share-label">Agent tokens</span>
            </button>
          ) : null}
        </header>

        <main className="app-content" id="app-content" tabIndex={-1}>
          {projects.state === "error" && !projectId ? (
            <p role="alert" className="app-error app-pad">
              {projects.message}
            </p>
          ) : !projectId ? (
            <div className="app-empty">
              <h2>{projects.state === "loading" ? "Loading…" : "No projects to show yet"}</h2>
              {projects.state === "ready" ? (
                <p>
                  {session
                    ? "You are not a member of any project."
                    : "Public projects appear here without signing in. Sign in to see yours."}
                </p>
              ) : null}
            </div>
          ) : route.surface === "graph" ? (
            <GraphView
              key={viewKey}
              projectId={projectId}
              nodeId={route.nodeId}
              focus={route.focus}
            />
          ) : route.surface === "docs" ? (
            <DocumentsView key={viewKey} projectId={projectId} doc={route.doc} />
          ) : (
            <Suspense fallback={<p className="app-muted app-pad">Loading whiteboards…</p>}>
              <BoardsView
                key={viewKey}
                api={api}
                projectId={projectId}
                boardId={route.boardId}
                signedIn={session === undefined ? null : session !== null}
                onCrumb={setCrumb}
                onSignIn={() => loginDialog.current?.showModal()}
              />
            </Suspense>
          )}
        </main>
      </div>

      <nav className="app-bottom-nav" aria-label="Views">
        {SURFACES.map((s) =>
          projectId ? (
            <a
              key={s.surface}
              href={hrefFor(to(projectId, s.surface))}
              onClick={linkClick(to(projectId, s.surface))}
              aria-current={route.surface === s.surface ? "page" : undefined}
            >
              <Icon name={s.icon} size={22} />
              {s.short}
            </a>
          ) : null,
        )}
      </nav>

      <CommandPalette
        open={paletteOpen}
        onClose={() => {
          setPaletteOpen(false);
        }}
        projectId={projectId}
        projects={list}
        signedIn={!!session}
        onSignIn={() => loginDialog.current?.showModal()}
        onSignOut={signOut}
        onShortcuts={() => {
          setShortcutsOpen(true);
        }}
      />
      <ShortcutsDialog
        open={shortcutsOpen}
        onClose={() => {
          setShortcutsOpen(false);
        }}
      />
      <dialog
        ref={loginDialog}
        className="app-dialog"
        aria-label="Sign in"
        onClick={(e) => {
          if (e.target === e.currentTarget) e.currentTarget.close();
        }}
      >
        <button
          type="button"
          className="app-icon-button app-dialog-close"
          aria-label="Close"
          onClick={() => loginDialog.current?.close()}
        >
          <Icon name="close" />
        </button>
        {authConfig === undefined ? (
          <p className="app-muted">Loading…</p>
        ) : (
          <SignIn
            api={api}
            config={authConfig}
            onSession={() => {
              loginDialog.current?.close();
              refresh();
            }}
          />
        )}
      </dialog>
      {session ? (
        <NewProjectDialog
          api={api}
          open={newProjectOpen}
          onClose={() => {
            setNewProjectOpen(false);
          }}
          onCreated={(id) => {
            refresh();
            navigate(to(id, "boards"));
          }}
        />
      ) : null}
      {project ? (
        <MembersDialog
          api={api}
          projectId={project.id}
          projectTitle={project.title}
          selfId={session?.principal_id ?? null}
          open={membersOpen}
          onClose={() => {
            setMembersOpen(false);
          }}
        />
      ) : null}
      {project && session ? (
        <TokensDialog
          api={api}
          projectId={project.id}
          projectTitle={project.title}
          open={tokensOpen}
          onClose={() => {
            setTokensOpen(false);
          }}
        />
      ) : null}
    </div>
  );
}
