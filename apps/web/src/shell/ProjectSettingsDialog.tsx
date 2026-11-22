import { useEffect, useRef, useState, type SyntheticEvent } from "react";
import { ApiError, type ApiClient } from "../lib/http.js";
import { Icon } from "./Icon.js";

export type LifecycleChange = "archive" | "restore" | "delete";
type View = "menu" | "archive" | "delete";

function problemOf(e: unknown): string {
  if (e instanceof ApiError && e.status === 403) return "Only the project owner can do that.";
  if (e instanceof ApiError && e.status === 409) {
    return "The project changed state in the meantime. Close this dialog and try again.";
  }
  if (e instanceof ApiError && e.status === 400) return "The name does not match the project name.";
  return e instanceof Error ? e.message : String(e);
}

const REMOVED = [
  "Graph nodes and edges",
  "Contributions",
  "Whiteboards",
  "Agent tokens",
  "Invitations",
];

/**
 * Project settings (#92), owner only: archive (plain confirm), restore, and permanent delete
 * (archived projects only; the exact project name must be typed). The server re-checks every rule.
 */
export function ProjectSettingsDialog(props: {
  api: ApiClient;
  projectId: string;
  projectTitle: string;
  archived: boolean;
  open: boolean;
  onClose: () => void;
  onChanged: (change: LifecycleChange) => void;
}) {
  const { api, open, projectId, projectTitle, archived } = props;
  const dialog = useRef<HTMLDialogElement>(null);
  const body = useRef<HTMLDivElement>(null);
  const [view, setView] = useState<View>("menu");
  const [typed, setTyped] = useState("");
  const [busy, setBusy] = useState(false);
  const inFlight = useRef(false);
  const [problem, setProblem] = useState<string | null>(null);

  useEffect(() => {
    const d = dialog.current;
    if (!d) return;
    if (open && !d.open) {
      setView("menu");
      setTyped("");
      setProblem(null);
      d.showModal();
    } else if (!open && d.open) d.close();
  }, [open]);

  // Move focus into the new step: the name field for delete, else the first action.
  useEffect(() => {
    if (!open) return;
    body.current?.querySelector<HTMLElement>("input, button")?.focus();
  }, [open, view]);

  // Tell the owner it is closed now, not when the async `close` event arrives: a reopen in between
  // (keyboard Enter on the opener) would otherwise be undone by that late event.
  const close = () => {
    dialog.current?.close();
    props.onClose();
  };

  const run = (work: () => Promise<void>, change: LifecycleChange) => {
    if (inFlight.current) return;
    inFlight.current = true;
    setBusy(true);
    setProblem(null);
    work().then(
      () => {
        inFlight.current = false;
        setBusy(false);
        props.onChanged(change);
        close();
      },
      (err: unknown) => {
        inFlight.current = false;
        setBusy(false);
        setProblem(problemOf(err));
      },
    );
  };

  const onDelete = (e: SyntheticEvent) => {
    e.preventDefault();
    if (typed !== projectTitle) return;
    run(() => api.deleteProject(projectId, typed), "delete");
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

  return (
    <dialog
      ref={dialog}
      className="app-dialog app-lifecycle"
      aria-labelledby="lifecycle-title"
      // A late close event after a reopen must not close it again.
      onClose={() => {
        if (!dialog.current?.open) props.onClose();
      }}
      onCancel={(e) => {
        if (busy) e.preventDefault();
        else props.onClose();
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
            <h2 id="lifecycle-title">Project settings</h2>
            <p className="note">“{projectTitle}”</p>
            {archived ? (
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
                      run(() => api.restoreProject(projectId), "restore");
                    }}
                  >
                    {busy ? "Restoring…" : "Restore"}
                  </button>
                </div>
                <div className="app-lifecycle-row app-lifecycle-danger">
                  <p>
                    <strong>Delete project</strong>
                    <span className="app-muted">
                      Permanently removes it. This cannot be undone.
                    </span>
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
            )}
          </>
        ) : view === "archive" ? (
          <>
            <h2 id="lifecycle-title">Archive “{projectTitle}”?</h2>
            <p className="note">
              The project becomes read-only for everyone and moves out of the main project list into
              Archived. Members can still open and read it. You can restore it at any time.
            </p>
            {problem ? (
              <p role="alert" className="app-error">
                {problem}
              </p>
            ) : null}
            <div className="app-dialog-actions">
              <button
                type="button"
                className="app-button app-touch"
                data-variant="primary"
                disabled={busy}
                onClick={() => {
                  run(() => api.archiveProject(projectId), "archive");
                }}
              >
                {busy ? "Archiving…" : "Archive project"}
              </button>
              {back}
            </div>
          </>
        ) : (
          <form onSubmit={onDelete} noValidate aria-labelledby="lifecycle-title">
            <h2 id="lifecycle-title">Delete “{projectTitle}” permanently?</h2>
            <p className="note">This cannot be undone. Everything in the project is removed:</p>
            <ul className="app-lifecycle-list">
              {REMOVED.map((r) => (
                <li key={r}>{r}</li>
              ))}
            </ul>
            <label htmlFor="lifecycle-confirm">
              <span>
                Type <strong className="app-lifecycle-name">{projectTitle}</strong> to confirm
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
            {problem ? (
              <p role="alert" className="app-error">
                {problem}
              </p>
            ) : null}
            <div className="app-dialog-actions">
              <button
                type="submit"
                className="app-button app-danger-solid app-touch"
                disabled={busy || typed !== projectTitle}
              >
                {busy ? "Deleting…" : "Delete project permanently"}
              </button>
              {back}
            </div>
          </form>
        )}
      </div>
    </dialog>
  );
}
