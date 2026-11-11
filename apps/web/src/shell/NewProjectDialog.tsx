import { useEffect, useRef, useState, type SyntheticEvent } from "react";
import { ApiError, type ApiClient, type ProjectVisibility } from "../lib/http.js";
import { Icon } from "./Icon.js";

function problemOf(e: unknown): string {
  if (e instanceof ApiError && e.code === "CONFLICT") {
    // Cap mirrors MAX_OWNED_PROJECTS (packages/api/src/projects.ts) and migration 011.
    return "You already own the maximum of 50 projects.";
  }
  if (e instanceof ApiError && e.status === 400) {
    return "Enter a project name of 1 to 200 characters.";
  }
  return e instanceof Error ? e.message : String(e);
}

/**
 * New project (#77): a signed-in person names a project and picks its visibility (private by
 * default). The server enforces the same limits; the caller opens the new project on success.
 */
export function NewProjectDialog(props: {
  api: ApiClient;
  open: boolean;
  onClose: () => void;
  onCreated: (id: string) => void;
}) {
  const { api, open } = props;
  const dialog = useRef<HTMLDialogElement>(null);
  const titleInput = useRef<HTMLInputElement>(null);
  const [title, setTitle] = useState("");
  const [visibility, setVisibility] = useState<ProjectVisibility>("private");
  const [busy, setBusy] = useState(false);
  // Synchronous guard: two quick submits can both run before `busy` re-renders.
  const inFlight = useRef(false);
  const [problem, setProblem] = useState<string | null>(null);

  useEffect(() => {
    const d = dialog.current;
    if (!d) return;
    if (open && !d.open) {
      setTitle("");
      setVisibility("private");
      setProblem(null);
      d.showModal();
      titleInput.current?.focus();
    } else if (!open && d.open) d.close();
  }, [open]);

  const onSubmit = (e: SyntheticEvent) => {
    e.preventDefault();
    if (inFlight.current) return;
    const name = title.trim();
    if (!name) {
      setProblem("Enter a project name.");
      return;
    }
    inFlight.current = true;
    setBusy(true);
    setProblem(null);
    api.createProject({ title: name, visibility }).then(
      (created) => {
        inFlight.current = false;
        setBusy(false);
        props.onCreated(created.id);
        dialog.current?.close();
      },
      (err: unknown) => {
        inFlight.current = false;
        setBusy(false);
        setProblem(problemOf(err));
      },
    );
  };

  return (
    <dialog
      ref={dialog}
      className="app-dialog"
      aria-labelledby="new-project-title"
      onClose={props.onClose}
      onCancel={(e) => {
        // Escape must not close the dialog while the request is in flight.
        if (busy) e.preventDefault();
      }}
      onClick={(e) => {
        if (e.target === e.currentTarget && !busy) e.currentTarget.close();
      }}
    >
      <button
        type="button"
        className="app-icon-button app-dialog-close"
        aria-label="Close"
        disabled={busy}
        onClick={() => dialog.current?.close()}
      >
        <Icon name="close" />
      </button>
      <h2 id="new-project-title">New project</h2>
      <p className="note">
        A project holds its own knowledge graph, whiteboards and members. You become its owner.
      </p>
      <form onSubmit={onSubmit} noValidate aria-label="Create a project">
        <label htmlFor="new-project-name">
          Project name
          <input
            ref={titleInput}
            id="new-project-name"
            autoComplete="off"
            required
            maxLength={200}
            disabled={busy}
            value={title}
            onChange={(e) => {
              setTitle(e.target.value);
            }}
          />
        </label>
        <fieldset className="app-token-scopes">
          <legend>Visibility</legend>
          <label className="app-check">
            <input
              type="radio"
              name="new-project-visibility"
              checked={visibility === "private"}
              disabled={busy}
              onChange={() => {
                setVisibility("private");
              }}
            />
            <span>
              Private <span className="app-muted">Only members can see it.</span>
            </span>
          </label>
          <label className="app-check">
            <input
              type="radio"
              name="new-project-visibility"
              checked={visibility === "public"}
              disabled={busy}
              onChange={() => {
                setVisibility("public");
              }}
            />
            <span>
              Public <span className="app-muted">Anyone can read it, signed in or not.</span>
            </span>
          </label>
        </fieldset>
        {problem ? (
          <p role="alert" className="app-error">
            {problem}
          </p>
        ) : null}
        <div className="app-dialog-actions">
          <button type="submit" disabled={busy}>
            {busy ? "Creating…" : "Create"}
          </button>
          <button
            type="button"
            className="app-button"
            disabled={busy}
            onClick={() => dialog.current?.close()}
          >
            Cancel
          </button>
        </div>
      </form>
    </dialog>
  );
}
