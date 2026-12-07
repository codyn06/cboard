import { lazy, Suspense, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { formatUpdatePercent, useDesktopUpdater } from "../lib/desktop.js";
import { ApiClient, type Session } from "../lib/http.js";
import { NewProjectDialog } from "./NewProjectDialog.js";
import { SettingsDialog, type LifecycleChange, type SettingsSection } from "./SettingsDialog.js";
import { landingProject, partition, readLastProject, rememberProject } from "./lifecycle.js";
import { DocumentsView } from "../docs/DocumentsView.js";
import { GraphView } from "../graph/GraphView.js";
import { JournalView } from "../journal/JournalView.js";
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
  owner_id: string;
  archived: boolean;
}

type Projects =
  | { state: "loading" }
  | { state: "error"; message: string }
  | { state: "ready"; projects: Project[] };

const SURFACES: { surface: Surface; label: string; short: string; icon: IconName }[] = [
  { surface: "boards", label: "Whiteboards", short: "Boards", icon: "boards" },
  { surface: "graph", label: "Knowledge graph", short: "Graph", icon: "graph" },
  { surface: "docs", label: "Document views", short: "Documents", icon: "doc" },
  { surface: "journal", label: "Journal", short: "Journal", icon: "journal" },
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
  const desktopUpdater = useDesktopUpdater();
  const route = useRoute();
  const [projects, setProjects] = useState<Projects>({ state: "loading" });
  const [session, setSession] = useState<Session | null | undefined>(undefined);
  const [serverActive, setServerActive] = useState<string | null | undefined>(undefined);
  const [menuOpen, setMenuOpen] = useState(false);
  const [crumb, setCrumb] = useState<string | null>(null);
  const [paletteOpen, setPaletteOpen] = useState(false);
  const [shortcutsOpen, setShortcutsOpen] = useState(false);
  const [newProjectOpen, setNewProjectOpen] = useState(false);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [settingsSection, setSettingsSection] = useState<SettingsSection>("account");
  const menuButton = useRef<HTMLButtonElement>(null);
  const sidebar = useRef<HTMLElement>(null);
  const lastSyncedRef = useRef<string | null | undefined>(undefined);
  const syncQueueRef = useRef<Promise<void>>(Promise.resolve());

  const refresh = useCallback(() => {
    void Promise.all([
      api.listProjects().then(
        (list): Projects => ({ state: "ready", projects: list }),
        (e: unknown): Projects => ({ state: "error", message: message(e) }),
      ),
      api.session().catch(() => null),
      api.getActiveProject().catch(() => null),
    ]).then(([list, current, activeId]) => {
      setProjects(list);
      setSession(current);
      setServerActive(activeId);
    });
  }, [api]);
  useEffect(refresh, [refresh]);

  // `/` (or any unknown path) opens the server-pinned project, else the last-used active project.
  const list = useMemo(() => (projects.state === "ready" ? projects.projects : []), [projects]);
  const landing =
    (serverActive !== undefined && serverActive !== null
      ? list.find((p) => p.id === serverActive)?.id
      : undefined) ?? landingProject(list, readLastProject());
  const missing =
    projects.state === "ready" &&
    serverActive !== undefined &&
    session !== undefined &&
    route.projectId !== null &&
    !list.some((p) => p.id === route.projectId);
  useEffect(() => {
    if (projects.state !== "ready" || serverActive === undefined || session === undefined) return;
    if (route.projectId === null || missing) {
      if (landing) navigate(to(landing, "graph"), { replace: true });
      else if (missing) navigate(to("", "graph"), { replace: true });
    }
  }, [projects.state, serverActive, session, route.projectId, missing, landing]);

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
  const { active: activeProjects, archived: archivedProjects } = partition(list);
  const isOwner = !!project;
  useEffect(() => {
    if (project && !project.archived) rememberProject(project.id);
  }, [project]);
  useEffect(() => {
    if (!session || projects.state !== "ready" || serverActive === undefined) return;
    if ((route.projectId === null || missing) && landing !== null) return;
    if (lastSyncedRef.current === undefined) {
      lastSyncedRef.current = serverActive;
    }
    const target = project ? project.id : null;
    if (lastSyncedRef.current === target) return;
    lastSyncedRef.current = target;
    syncQueueRef.current = syncQueueRef.current
      .then(() => api.setActiveProject(target))
      .catch(() => undefined);
  }, [api, session, projects.state, serverActive, route.projectId, missing, landing, project]);

  const openSettings = (section: SettingsSection) => {
    setSettingsSection(section);
    setSettingsOpen(true);
  };
  const onLifecycle = (change: LifecycleChange) => {
    if (change !== "delete") {
      refresh();
      return;
    }
    // The project is gone: leave it at once for the last-used active project (or the empty state).
    const rest = list.filter((p) => p.id !== projectId);
    setProjects({ state: "ready", projects: rest });
    navigate(to(landingProject(rest, readLastProject()) ?? "", "graph"), { replace: true });
    refresh();
  };
  const current = SURFACES.find((s) => s.surface === route.surface) ?? SURFACES[1];
  const viewLabel = route.surface === "docs" ? DOC_LABEL[route.doc] : current?.label;
  const viewKey = projectId ?? "";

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
          {activeProjects.map((p) => (
            <option key={p.id} value={p.id}>
              {p.title}
            </option>
          ))}
          {archivedProjects.length ? (
            <optgroup label="Archived">
              {archivedProjects.map((p) => (
                <option key={p.id} value={p.id}>
                  {p.title}
                </option>
              ))}
            </optgroup>
          ) : null}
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
          <button
            type="button"
            className="app-nav-item"
            aria-haspopup="dialog"
            onClick={() => {
              openSettings("account");
            }}
          >
            <Icon name="settings" />
            <span className="app-nav-label">Settings</span>
          </button>
          <div className="app-account">
            <span className="app-avatar" aria-hidden="true">
              {(session?.display_name ?? "You").slice(0, 2).toUpperCase()}
            </span>
            <span className="app-account-text">
              <span>Local workspace</span>
              <span className="app-muted">{session?.display_name ?? "You"}</span>
            </span>
          </div>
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
          {desktopUpdater.available ? (
            <button
              type="button"
              className="app-button app-update-btn"
              data-error={desktopUpdater.error ? "true" : undefined}
              disabled={desktopUpdater.installing}
              title={
                desktopUpdater.error
                  ? `Update failed: ${desktopUpdater.error} (click to retry)`
                  : `Download and install cboard v${desktopUpdater.available.version}`
              }
              onClick={() => {
                void desktopUpdater.installNow();
              }}
            >
              {desktopUpdater.installing
                ? (() => {
                    const pct = formatUpdatePercent(desktopUpdater.progress);
                    return pct !== null ? `Updating ${String(pct)}%…` : "Updating…";
                  })()
                : desktopUpdater.error
                  ? `Retry v${desktopUpdater.available.version}`
                  : `Update v${desktopUpdater.available.version}`}
            </button>
          ) : null}
          {isOwner ? (
            <button
              type="button"
              className="app-button app-share"
              aria-haspopup="dialog"
              aria-label="Project settings"
              onClick={() => {
                openSettings("project");
              }}
            >
              <Icon name="settings" />
              <span className="app-share-label">Project settings</span>
            </button>
          ) : null}
        </header>
        {project?.archived ? (
          <div role="status" className="app-banner">
            <p>
              <strong>This project is archived.</strong> It is read-only: nothing can be added or
              changed until it is restored.
            </p>
            {isOwner ? (
              <button
                type="button"
                className="app-button app-touch"
                onClick={() => {
                  openSettings("project");
                }}
              >
                Restore project…
              </button>
            ) : null}
          </div>
        ) : null}

        <main className="app-content" id="app-content" tabIndex={-1}>
          {projects.state === "error" && !projectId ? (
            <p role="alert" className="app-error app-pad">
              {projects.message}
            </p>
          ) : !projectId ? (
            <div className="app-empty">
              <h2>{projects.state === "loading" ? "Loading…" : "No projects yet"}</h2>
              {projects.state === "ready" ? (
                <p>Create a project from the sidebar to get started.</p>
              ) : null}
            </div>
          ) : route.surface === "graph" ? (
            <GraphView
              key={viewKey}
              projectId={projectId}
              nodeId={route.nodeId}
              focus={route.focus}
              api={api}
              isPublic={project?.visibility === "public"}
              archived={project?.archived ?? false}
            />
          ) : route.surface === "docs" ? (
            <DocumentsView key={viewKey} projectId={projectId} doc={route.doc} />
          ) : route.surface === "journal" ? (
            <JournalView
              key={viewKey}
              api={api}
              projectId={projectId}
              selfId={session?.principal_id ?? null}
              archived={project?.archived ?? false}
            />
          ) : (
            <Suspense fallback={<p className="app-muted app-pad">Loading whiteboards…</p>}>
              <BoardsView
                key={viewKey}
                api={api}
                projectId={projectId}
                boardId={route.boardId}
                onCrumb={setCrumb}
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
        onShortcuts={() => {
          setShortcutsOpen(true);
        }}
        onSettings={() => {
          openSettings("account");
        }}
      />
      <ShortcutsDialog
        open={shortcutsOpen}
        onClose={() => {
          setShortcutsOpen(false);
        }}
      />
      {session ? (
        <NewProjectDialog
          api={api}
          open={newProjectOpen}
          onClose={() => {
            setNewProjectOpen(false);
          }}
          onCreated={(id) => {
            // List first, then navigate: a project missing from the list is treated as gone.
            api.listProjects().then(
              (fresh) => {
                setProjects({ state: "ready", projects: fresh });
                navigate(to(id, "boards"));
              },
              () => {
                refresh();
                navigate(to(id, "boards"));
              },
            );
          }}
        />
      ) : null}
      <SettingsDialog
        api={api}
        session={session}
        project={project ? { ...project, isOwner } : null}
        section={settingsSection}
        open={settingsOpen}
        onClose={() => {
          setSettingsOpen(false);
        }}
        onChanged={onLifecycle}
        onRefresh={refresh}
        desktopUpdater={desktopUpdater}
      />
    </div>
  );
}
