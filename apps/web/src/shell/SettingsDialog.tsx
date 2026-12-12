import { useEffect, useRef, useState, type KeyboardEvent, type SyntheticEvent } from "react";
import {
  formatUpdatePercent,
  getDesktopPrefs,
  isDesktop,
  onDesktopPrefsChanged,
  setDesktopPrefs,
  type DesktopUpdaterController,
} from "../lib/desktop.js";
import { ApiError, type ApiClient, type Session } from "../lib/http.js";
import { useTheme, type ThemePreference } from "../lib/theme.js";
import { Icon } from "./Icon.js";

export type LifecycleChange = "archive" | "restore" | "delete";
export type SettingsSection = "account" | "project";
type View = "menu" | "archive" | "delete";
type Op = "rename" | "visibility" | "lifecycle" | "name";

function problemOf(e: unknown, op: Op): string {
  if (e instanceof ApiError && e.status === 403) {
    return op === "rename"
      ? "Only the project owner or an admin can rename the project."
      : op === "name"
        ? "You cannot change that name."
        : "Only the project owner can do that.";
  }
  if (e instanceof ApiError && e.status === 409) {
    return "The project changed state in the meantime. Close this dialog and try again.";
  }
  if (e instanceof ApiError && e.status === 400) {
    return op === "lifecycle"
      ? "The name does not match the project name."
      : op === "visibility"
        ? "That visibility is not allowed."
        : "Enter a name of 1 to 200 characters.";
  }
  return e instanceof Error ? e.message : String(e);
}

const REMOVED = ["Graph nodes and edges", "Contributions", "Whiteboards", "Journal entries"];

const THEMES: { value: ThemePreference; label: string }[] = [
  { value: "light", label: "Light" },
  { value: "dark", label: "Dark" },
  { value: "system", label: "Match system" },
];

/** Radiogroup semantics: one tab stop on the checked option, arrows move and select. */
function ThemeControl() {
  const { preference, setPreference } = useTheme();
  const group = useRef<HTMLDivElement>(null);
  const onKey = (e: KeyboardEvent) => {
    const step =
      e.key === "ArrowRight" || e.key === "ArrowDown"
        ? 1
        : e.key === "ArrowLeft" || e.key === "ArrowUp"
          ? -1
          : 0;
    if (!step) return;
    e.preventDefault();
    const at = THEMES.findIndex((t) => t.value === preference);
    const next = THEMES[(at + step + THEMES.length) % THEMES.length];
    if (!next) return;
    setPreference(next.value);
    group.current?.querySelectorAll<HTMLElement>('[role="radio"]')[THEMES.indexOf(next)]?.focus();
  };
  return (
    <div
      ref={group}
      className="app-segmented"
      role="radiogroup"
      aria-labelledby="settings-theme-label"
      onKeyDown={onKey}
    >
      {THEMES.map((t) => (
        <button
          key={t.value}
          type="button"
          role="radio"
          aria-checked={preference === t.value}
          tabIndex={preference === t.value ? 0 : -1}
          className="app-segment"
          onClick={() => {
            setPreference(t.value);
          }}
        >
          {t.label}
        </button>
      ))}
    </div>
  );
}

/**
 * Settings: one dialog with an Account section (theme, display name) and a Project section
 * (name, visibility, members and tokens links, archive / restore / delete). Archive, restore and
 * permanent delete are owner only (#92; delete needs the archived project's exact name typed);
 * rename is owner or admin; visibility is owner only. The server re-checks every rule.
 */
export function SettingsDialog(props: {
  api: ApiClient;
  session: Session | null | undefined;
  project: {
    id: string;
    title: string;
    visibility: string;
    archived: boolean;
    isOwner: boolean;
  } | null;
  section: SettingsSection;
  open: boolean;
  onClose: () => void;
  onChanged: (change: LifecycleChange) => void;
  /** The session name or the project's name/visibility changed: reload them. */
  onRefresh: () => void;
  desktopUpdater?: DesktopUpdaterController;
}) {
  const { api, desktopUpdater, open, project, session } = props;
  const dialog = useRef<HTMLDialogElement>(null);
  const body = useRef<HTMLDivElement>(null);
  const [view, setView] = useState<View>("menu");
  const [typed, setTyped] = useState("");
  const [busy, setBusy] = useState(false);
  const inFlight = useRef(false);
  const [problem, setProblem] = useState<string | null>(null);
  const [saved, setSaved] = useState("");
  const [editing, setEditing] = useState(false);
  const editingRef = useRef(false);
  const [draft, setDraft] = useState("");
  const [nameDraft, setNameDraft] = useState("");
  const [confirmPublic, setConfirmPublic] = useState(false);
  const desktop = isDesktop();
  const [unloadUiOnClose, setUnloadUiOnClose] = useState(false);
  const [desktopSaving, setDesktopSaving] = useState(false);
  const [desktopProblem, setDesktopProblem] = useState<string | null>(null);

  const setEdit = (on: boolean) => {
    editingRef.current = on;
    setEditing(on);
  };

  useEffect(() => {
    const d = dialog.current;
    if (!d) return;
    if (open && !d.open) {
      setView("menu");
      setTyped("");
      setProblem(null);
      setSaved("");
      setEdit(false);
      setConfirmPublic(false);
      setDesktopProblem(null);
      setNameDraft(session?.display_name ?? "");
      d.showModal();
    } else if (!open && d.open) d.close();
  }, [open]);

  // Sync desktop preferences on open and listen for live tray menu toggles while open.
  useEffect(() => {
    if (!open || !desktop) return;
    let active = true;
    let unlisten: (() => void) | null = null;
    void getDesktopPrefs().then(
      (prefs) => {
        if (active) setUnloadUiOnClose(prefs.unload_ui_on_close);
      },
      () => {},
    );
    void onDesktopPrefsChanged((prefs) => {
      if (active) setUnloadUiOnClose(prefs.unload_ui_on_close);
    }).then(
      (stop) => {
        if (active) unlisten = stop;
        else stop();
      },
      () => {},
    );
    return () => {
      active = false;
      unlisten?.();
    };
  }, [open, desktop]);

  // Move focus into the new step: the checked theme or the first project control for the opening
  // section, else the first control of the step.
  useEffect(() => {
    if (!open) return;
    const root = body.current;
    if (!root) return;
    const first =
      view === "menu"
        ? props.section === "project"
          ? root.querySelector<HTMLElement>(
              '[data-section="project"] button:not(:disabled), [data-section="project"] input:not(:disabled)',
            )
          : root.querySelector<HTMLElement>('[role="radio"][aria-checked="true"]')
        : null;
    (first ?? root.querySelector<HTMLElement>("input, button"))?.focus();
  }, [open, view, props.section]);

  // Tell the owner it is closed now, not when the async close event arrives: a reopen in between
  // (keyboard Enter on the opener) would otherwise be undone by that late event.
  const close = () => {
    dialog.current?.close();
    props.onClose();
  };

  const start = (): boolean => {
    if (inFlight.current) return false;
    inFlight.current = true;
    setBusy(true);
    setProblem(null);
    setSaved("");
    return true;
  };
  const finish = () => {
    inFlight.current = false;
    setBusy(false);
  };

  const run = (work: () => Promise<void>, change: LifecycleChange) => {
    if (!start()) return;
    work().then(
      () => {
        finish();
        props.onChanged(change);
        close();
      },
      (err: unknown) => {
        finish();
        setProblem(problemOf(err, "lifecycle"));
      },
    );
  };

  // A save that keeps the dialog open: shows "Saved", then asks the shell to reload.
  const save = (work: () => Promise<unknown>, op: Op, done: string, after?: () => void) => {
    if (!start()) return;
    work().then(
      () => {
        finish();
        after?.();
        setSaved(done);
        props.onRefresh();
      },
      (err: unknown) => {
        finish();
        setProblem(problemOf(err, op));
      },
    );
  };

  const onDelete = (e: SyntheticEvent) => {
    e.preventDefault();
    if (!project || typed !== project.title) return;
    run(() => api.deleteProject(project.id, typed), "delete");
  };

  const back = (
    <button
      type="button"
      className="app-button app-touch"
      disabled={busy}
      onClick={() => {
        setView("menu");
        setProblem(null);
        setTyped("");
      }}
    >
      Back
    </button>
  );

  const alert = problem ? (
    <p role="alert" className="app-error">
      {problem}
    </p>
  ) : null;

  const archived = project?.archived ?? false;
  const canRename = !!project && !archived && project.isOwner;
  const title = project?.title ?? "";
  const trimmedName = nameDraft.trim();
  const trimmedTitle = draft.trim();

  const accountSection = (
    <section data-section="account" aria-labelledby="settings-account">
      <h3 id="settings-account">Account</h3>
      <div className="app-settings-field">
        <span id="settings-theme-label" className="app-settings-label">
          Theme
        </span>
        <ThemeControl />
        <span className="app-muted">Saved on this device.</span>
      </div>
      {session ? (
        <form
          className="app-settings-field"
          noValidate
          onSubmit={(e) => {
            e.preventDefault();
            if (!trimmedName) return;
            save(
              () => api.setDisplayName(trimmedName),
              "name",
              "Display name saved.",
              () => {
                setNameDraft(trimmedName);
              },
            );
          }}
        >
          <label htmlFor="settings-display-name">Display name</label>
          <div className="app-settings-inline">
            <input
              id="settings-display-name"
              autoComplete="off"
              maxLength={200}
              disabled={busy}
              value={nameDraft}
              onChange={(e) => {
                setNameDraft(e.target.value);
              }}
            />
            <button
              type="submit"
              className="app-button app-touch"
              data-variant="primary"
              disabled={busy || !trimmedName}
            >
              Save
            </button>
          </div>
          <span className="app-muted">1 to 200 characters.</span>
        </form>
      ) : null}
    </section>
  );

  const projectSection = project ? (
    <section data-section="project" aria-labelledby="settings-project">
      <h3 id="settings-project">This project</h3>
      <div className="app-settings-field">
        <span className="app-settings-label" id="settings-name-label">
          Name
        </span>
        {editing ? (
          <form
            className="app-settings-inline"
            noValidate
            onSubmit={(e) => {
              e.preventDefault();
              if (!trimmedTitle) return;
              save(
                () => api.renameProject(project.id, trimmedTitle),
                "rename",
                "Name saved.",
                () => {
                  setEdit(false);
                },
              );
            }}
          >
            <input
              aria-labelledby="settings-name-label"
              autoComplete="off"
              maxLength={200}
              disabled={busy}
              value={draft}
              onChange={(e) => {
                setDraft(e.target.value);
              }}
              onKeyDown={(e) => {
                if (e.key !== "Escape") return;
                // Cancels the edit, not the dialog.
                e.preventDefault();
                e.stopPropagation();
                setEdit(false);
                setProblem(null);
              }}
              autoFocus
            />
            <button
              type="submit"
              className="app-button app-touch"
              data-variant="primary"
              disabled={busy || !trimmedTitle}
              aria-label="Save project name"
            >
              Save
            </button>
            <button
              type="button"
              className="app-button app-touch"
              disabled={busy}
              onClick={() => {
                setEdit(false);
                setProblem(null);
              }}
            >
              Cancel
            </button>
          </form>
        ) : (
          <div className="app-settings-inline">
            <span className="app-settings-value" aria-labelledby="settings-name-label">
              {title}
            </span>
            {canRename ? (
              <button
                type="button"
                className="app-button app-touch"
                aria-label="Rename project"
                onClick={() => {
                  setDraft(title);
                  setSaved("");
                  setEdit(true);
                }}
              >
                Rename
              </button>
            ) : null}
          </div>
        )}
        {archived ? (
          <span className="app-muted">Archived projects are read-only. Restore it to rename.</span>
        ) : null}
      </div>

      <div className="app-settings-field">
        <span className="app-settings-label" id="settings-visibility-label">
          Visibility
        </span>
        {project.isOwner ? (
          <div className="app-settings-inline">
            <button
              type="button"
              role="switch"
              className="app-switch app-touch"
              aria-checked={project.visibility === "public"}
              aria-labelledby="settings-visibility-label settings-visibility-state"
              disabled={busy || archived}
              onClick={() => {
                if (project.visibility === "public") {
                  setConfirmPublic(false);
                  save(
                    () => api.setProjectVisibility(project.id, "private"),
                    "visibility",
                    "Project is now private.",
                  );
                } else setConfirmPublic(true);
              }}
            >
              <span className="app-switch-track" aria-hidden="true" />
            </button>
            <span id="settings-visibility-state">
              {project.visibility === "public" ? "Public" : "Private"}
            </span>
          </div>
        ) : (
          <span className="app-settings-value">
            {project.visibility === "public" ? "Public" : "Private"}
          </span>
        )}
        {confirmPublic && !archived ? (
          <div
            className="app-settings-confirm"
            role="group"
            aria-label="Confirm making the project public"
          >
            <p>
              Make <strong className="app-lifecycle-name">{title}</strong> public? Only nodes marked
              public are visible to people outside the project. Everything else stays private to
              members.
            </p>
            <div className="app-dialog-actions">
              <button
                type="button"
                className="app-button app-touch"
                data-variant="primary"
                disabled={busy}
                onClick={() => {
                  save(
                    () => api.setProjectVisibility(project.id, "public"),
                    "visibility",
                    "Project is now public.",
                    () => {
                      setConfirmPublic(false);
                    },
                  );
                }}
              >
                Make public
              </button>
              <button
                type="button"
                className="app-button app-touch"
                disabled={busy}
                onClick={() => {
                  setConfirmPublic(false);
                }}
              >
                Cancel
              </button>
            </div>
          </div>
        ) : null}
        {archived ? (
          <span className="app-muted">Locked while the project is archived.</span>
        ) : !project.isOwner ? (
          <span className="app-muted">Only the project owner can change visibility.</span>
        ) : null}
      </div>

      {project.isOwner ? (
        archived ? (
          <>
            <div className="app-lifecycle-row">
              <p>
                <strong>Restore project</strong>
                <span className="app-muted">
                  Makes it editable again and brings it back to the project list.
                </span>
              </p>
              <button
                type="button"
                className="app-button app-touch"
                disabled={busy}
                onClick={() => {
                  run(() => api.restoreProject(project.id), "restore");
                }}
              >
                {busy ? "Restoring…" : "Restore"}
              </button>
            </div>
            <div className="app-lifecycle-row app-lifecycle-danger">
              <p>
                <strong>Delete project</strong>
                <span className="app-muted">Permanently removes it. This cannot be undone.</span>
              </p>
              <button
                type="button"
                className="app-button app-danger app-touch"
                disabled={busy}
                onClick={() => {
                  setView("delete");
                }}
              >
                Delete…
              </button>
            </div>
          </>
        ) : (
          <div className="app-lifecycle-row">
            <p>
              <strong>Archive project</strong>
              <span className="app-muted">
                Makes it read-only and moves it out of the project list. You can restore it.
              </span>
            </p>
            <button
              type="button"
              className="app-button app-touch"
              disabled={busy}
              onClick={() => {
                setView("archive");
              }}
            >
              Archive…
            </button>
          </div>
        )
      ) : null}
    </section>
  ) : null;

  const updatePct = formatUpdatePercent(desktopUpdater?.progress ?? null);

  const desktopSection = desktop ? (
    <section data-section="desktop" aria-labelledby="settings-desktop">
      <h3 id="settings-desktop">Desktop &amp; Updates</h3>
      <div className="app-settings-field">
        <span className="app-settings-label" id="settings-unload-label">
          Unload UI when closed to tray
        </span>
        <div className="app-settings-inline">
          <button
            type="button"
            role="switch"
            className="app-switch app-touch"
            aria-checked={unloadUiOnClose}
            aria-labelledby="settings-unload-label settings-unload-state"
            disabled={desktopSaving}
            onClick={() => {
              const next = !unloadUiOnClose;
              setDesktopSaving(true);
              setDesktopProblem(null);
              void setDesktopPrefs(next).then(
                (prefs) => {
                  setUnloadUiOnClose(prefs.unload_ui_on_close);
                  setDesktopSaving(false);
                  setSaved("Desktop preference saved.");
                },
                (err: unknown) => {
                  setDesktopSaving(false);
                  setDesktopProblem(err instanceof Error ? err.message : String(err));
                },
              );
            }}
          >
            <span className="app-switch-track" aria-hidden="true" />
          </button>
          <span id="settings-unload-state">{unloadUiOnClose ? "Enabled" : "Disabled"}</span>
        </div>
        <span className="app-muted">
          Destroys the WebView when closed to the system tray (0 MB UI memory) while keeping the
          local MCP server running.
        </span>
        {desktopProblem ? (
          <p role="alert" className="app-error">
            {desktopProblem}
          </p>
        ) : null}
      </div>

      {desktopUpdater ? (
        <div className="app-settings-field">
          <span className="app-settings-label" id="settings-updates-label">
            Updates
          </span>
          <div className="app-settings-inline">
            <span className="app-settings-value" aria-labelledby="settings-updates-label">
              {desktopUpdater.version ? `v${desktopUpdater.version}` : "cboard desktop"}
            </span>
            <button
              type="button"
              className="app-button app-touch"
              disabled={desktopUpdater.checking || desktopUpdater.installing}
              onClick={() => {
                void desktopUpdater.checkNow();
              }}
            >
              {desktopUpdater.checking ? "Checking…" : "Check for updates"}
            </button>
            {desktopUpdater.available ? (
              <button
                type="button"
                className="app-button app-touch app-update-btn"
                disabled={desktopUpdater.installing}
                onClick={() => {
                  void desktopUpdater.installNow();
                }}
              >
                {desktopUpdater.installing
                  ? updatePct !== null
                    ? `Installing… ${String(updatePct)}%`
                    : "Installing…"
                  : `Install v${desktopUpdater.available.version} & Restart`}
              </button>
            ) : null}
          </div>
          {desktopUpdater.error ? (
            <p role="alert" className="app-error">
              {desktopUpdater.error}
            </p>
          ) : desktopUpdater.available ? (
            <span className="app-muted">
              Version v{desktopUpdater.available.version} is ready to download and install.
            </span>
          ) : desktopUpdater.checkedOnce ? (
            <span className="app-muted">You are up to date.</span>
          ) : null}
          {desktopUpdater.lastChecked !== null ? (
            <span className="app-muted">
              Last checked {new Date(desktopUpdater.lastChecked).toLocaleString()}
              {desktopUpdater.lastResult?.kind === "failed"
                ? ` (failed: ${desktopUpdater.lastResult.value})`
                : ""}
            </span>
          ) : null}
        </div>
      ) : null}
    </section>
  ) : null;

  return (
    <dialog
      ref={dialog}
      className="app-dialog app-lifecycle app-settings"
      aria-labelledby={view === "menu" ? "settings-title" : "lifecycle-title"}
      // A late close event after a reopen must not close it again.
      onClose={() => {
        if (!dialog.current?.open) props.onClose();
      }}
      onCancel={(e) => {
        if (busy || editingRef.current) {
          e.preventDefault();
          if (editingRef.current && !busy) setEdit(false);
        } else props.onClose();
      }}
      onClick={(e) => {
        if (e.target === e.currentTarget && !busy) close();
      }}
    >
      <button
        type="button"
        className="app-icon-button app-dialog-close"
        aria-label="Close"
        disabled={busy}
        onClick={close}
      >
        <Icon name="close" />
      </button>
      <div ref={body}>
        {view === "menu" ? (
          <>
            <h2 id="settings-title">Settings</h2>
            {accountSection}
            {desktopSection}
            {projectSection}
            {alert}
            <p role="status" className="app-muted app-settings-saved">
              {saved}
            </p>
          </>
        ) : view === "archive" && project ? (
          <>
            <h2 id="lifecycle-title">Archive “{title}”?</h2>
            <p className="note">
              The project becomes read-only for everyone and moves out of the main project list into
              Archived. Members can still open and read it. You can restore it at any time.
            </p>
            {alert}
            <div className="app-dialog-actions">
              <button
                type="button"
                className="app-button app-touch"
                data-variant="primary"
                disabled={busy}
                onClick={() => {
                  run(() => api.archiveProject(project.id), "archive");
                }}
              >
                {busy ? "Archiving…" : "Archive project"}
              </button>
              {back}
            </div>
          </>
        ) : project ? (
          <form onSubmit={onDelete} noValidate aria-labelledby="lifecycle-title">
            <h2 id="lifecycle-title">Delete “{title}” permanently?</h2>
            <p className="note">This cannot be undone. Everything in the project is removed:</p>
            <ul className="app-lifecycle-list">
              {REMOVED.map((r) => (
                <li key={r}>{r}</li>
              ))}
            </ul>
            <label htmlFor="lifecycle-confirm">
              <span>
                Type <strong className="app-lifecycle-name">{title}</strong> to confirm
              </span>
              <input
                id="lifecycle-confirm"
                autoComplete="off"
                spellCheck={false}
                disabled={busy}
                value={typed}
                onChange={(e) => {
                  setTyped(e.target.value);
                }}
              />
            </label>
            {alert}
            <div className="app-dialog-actions">
              <button
                type="submit"
                className="app-button app-danger-solid app-touch"
                disabled={busy || typed !== title}
              >
                {busy ? "Deleting…" : "Delete project permanently"}
              </button>
              {back}
            </div>
          </form>
        ) : null}
      </div>
    </dialog>
  );
}
