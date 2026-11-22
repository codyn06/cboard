import { useCallback, useEffect, useRef, useState } from "react";
import { DocMarkdown } from "../docs/DocMarkdown.js";
import {
  ApiError,
  JOURNAL_KINDS,
  JOURNAL_LIMITS,
  type ApiClient,
  type JournalEntry,
  type JournalKind,
  type JournalSide,
  type MemberRole,
} from "../lib/http.js";
import "./journal.css";

interface Props {
  api: ApiClient;
  projectId: string;
  /** The signed-in person's id, or null for a guest. */
  selfId: string | null;
  /** Project owner: the fallback role when the member list is not available. */
  ownerId: string | null;
  archived: boolean;
}

const SIDES: { side: JournalSide; label: string }[] = [
  { side: "human", label: "Human" },
  { side: "ai", label: "AI" },
];
const KIND_TONE: Record<JournalKind, string> = {
  did: "green",
  plan: "accent",
  idea: "amber",
  note: "blue",
};
const WRITERS: MemberRole[] = ["owner", "admin", "editor"];
const when = (iso: string) =>
  new Date(iso).toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" });
const failure = (e: unknown, fallback: string) =>
  e instanceof ApiError && e.status === 401
    ? "Your session expired. Sign in again."
    : e instanceof ApiError && e.status === 404
      ? "Journals are visible to project members only."
      : e instanceof ApiError && e.status === 403
        ? "You can only change your own entries."
        : e instanceof ApiError && e.status === 409
          ? "This project is archived, so its journals are read-only."
          : e instanceof ApiError && e.code === "BAD_REQUEST"
            ? "The entry was not accepted: check the title, text and tags."
            : fallback;

/** Comma-separated tags: trimmed, empties dropped; null with a reason when over the limits. */
function parseTags(raw: string): { tags: string[] } | { error: string } {
  const tags = [
    ...new Set(
      raw
        .split(",")
        .map((t) => t.trim())
        .filter(Boolean),
    ),
  ];
  if (tags.length > JOURNAL_LIMITS.tags)
    return { error: `Use at most ${String(JOURNAL_LIMITS.tags)} tags.` };
  if (tags.some((t) => t.length > JOURNAL_LIMITS.tag))
    return { error: `Each tag is at most ${String(JOURNAL_LIMITS.tag)} characters.` };
  return { tags };
}

/** Unsaved form values, kept by JournalView so a tab switch does not lose them. */
interface Draft {
  kind: JournalKind;
  title: string;
  body: string;
  tags: string;
  /** Edit drafts: the entry's updated_at when editing began; a changed entry drops the draft. */
  updatedAt?: string;
}
type Drafts = React.RefObject<Map<string, Draft>>;
// Entry titles are h3, so Markdown headings in a body start at h4.
const BODY_HEADING = 4;

function Editor({
  projectId,
  initial,
  draft,
  onDraft,
  submitLabel,
  busy,
  onSubmit,
  onCancel,
  idPrefix,
}: {
  projectId: string;
  initial: { kind?: JournalKind; title: string; body: string; tags: string };
  draft: Draft | undefined;
  onDraft: (d: Draft | null) => void;
  submitLabel: string;
  busy: boolean;
  onSubmit: (v: {
    kind: JournalKind;
    title: string;
    body_md: string;
    tags: string[];
  }) => Promise<void>;
  onCancel?: () => void;
  idPrefix: string;
}) {
  const [values, setValues] = useState<Draft>(
    draft ?? {
      kind: initial.kind ?? "note",
      title: initial.title,
      body: initial.body,
      tags: initial.tags,
    },
  );
  const { kind, title, body, tags } = values;
  // The draft is stored from an effect, so it always matches the committed state; it is only
  // stored once the person has typed, so opening an editor does not create one by itself.
  const touched = useRef(draft !== undefined);
  const latest = useRef(values);
  useEffect(() => {
    latest.current = values;
    if (touched.current) onDraft(values);
  }, [values, onDraft]);
  const change = (patch: Partial<Draft>) => {
    touched.current = true;
    setValues((v) => ({ ...v, ...patch }));
  };
  const [preview, setPreview] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const id = (name: string) => `${idPrefix}-${name}`;

  const submit = async (e: React.SubmitEvent<HTMLFormElement>) => {
    e.preventDefault();
    const parsed = parseTags(tags);
    if ("error" in parsed) {
      setError(parsed.error);
      return;
    }
    if (!title.trim()) {
      setError("Give the entry a title.");
      return;
    }
    setError(null);
    try {
      await onSubmit({ kind, title: title.trim(), body_md: body, tags: parsed.tags });
      // New-entry composer only: keep what was typed meanwhile, and the chosen kind either way.
      const l = latest.current;
      if (!initial.title && l.title === title && l.body === body && l.tags === tags) {
        setValues((v) => ({ ...v, title: "", body: "", tags: "" }));
        setPreview(false);
      }
    } catch (err) {
      setError(failure(err, "Could not save the entry. Try again."));
    }
  };

  return (
    <form className="jr-form" onSubmit={(e) => void submit(e)}>
      <div className="jr-form-row">
        <label htmlFor={id("title")}>
          Title
          <input
            id={id("title")}
            className="app-input"
            value={title}
            maxLength={JOURNAL_LIMITS.title}
            required
            onChange={(e) => {
              change({ title: e.target.value });
            }}
          />
        </label>
        {initial.kind === undefined && (
          <label htmlFor={id("kind")}>
            Kind
            <select
              id={id("kind")}
              className="app-select"
              value={kind}
              onChange={(e) => {
                change({ kind: e.target.value as JournalKind });
              }}
            >
              {JOURNAL_KINDS.map((k) => (
                <option key={k} value={k}>
                  {k}
                </option>
              ))}
            </select>
          </label>
        )}
      </div>
      <div className="jr-body-head">
        <label htmlFor={id("body")}>{preview ? "Preview" : "Text (Markdown)"}</label>
        <div className="jr-toggle" role="group" aria-label="Text view">
          <button
            type="button"
            className="app-button app-button-s"
            aria-pressed={!preview}
            onClick={() => {
              setPreview(false);
            }}
          >
            Write
          </button>
          <button
            type="button"
            className="app-button app-button-s"
            aria-pressed={preview}
            onClick={() => {
              setPreview(true);
            }}
          >
            Preview
          </button>
        </div>
      </div>
      {preview ? (
        <div className="jr-preview" aria-label="Preview of the text">
          {body.trim() ? (
            <DocMarkdown markdown={body} projectId={projectId} headingLevel={BODY_HEADING} />
          ) : (
            <p className="app-muted">Nothing to preview yet.</p>
          )}
        </div>
      ) : (
        <textarea
          id={id("body")}
          className="jr-textarea"
          rows={5}
          value={body}
          maxLength={JOURNAL_LIMITS.body}
          onChange={(e) => {
            change({ body: e.target.value });
          }}
        />
      )}
      <label htmlFor={id("tags")}>
        Tags (comma-separated)
        <input
          id={id("tags")}
          className="app-input"
          value={tags}
          onChange={(e) => {
            change({ tags: e.target.value });
          }}
        />
      </label>
      {error ? (
        <p role="alert" className="app-error">
          {error}
        </p>
      ) : null}
      <div className="jr-actions">
        <button type="submit" className="app-button" data-variant="primary" disabled={busy}>
          {submitLabel}
        </button>
        {onCancel ? (
          <button type="button" className="app-button" onClick={onCancel}>
            Cancel
          </button>
        ) : null}
      </div>
    </form>
  );
}

function Entry({
  entry,
  projectId,
  mine,
  canWrite,
  author,
  busy,
  drafts,
  onSave,
  onDone,
  onDelete,
}: {
  drafts: Drafts;
  entry: JournalEntry;
  projectId: string;
  mine: boolean;
  canWrite: boolean;
  author: string;
  busy: boolean;
  onSave: (v: { title: string; body_md: string; tags: string[] }) => Promise<void>;
  onDone: (done: boolean) => Promise<void>;
  onDelete: () => Promise<void>;
}) {
  const draftKey = `edit-${entry.id}`;
  // An edit in progress survives a tab switch: its draft is still stored, so reopen the editor.
  const stored = drafts.current.get(draftKey);
  const liveDraft = stored?.updatedAt === entry.updated_at ? stored : undefined;
  const [mode, setMode] = useState<"view" | "edit" | "confirm">(liveDraft ? "edit" : "view");
  const [error, setError] = useState<string | null>(null);
  const setDraft = (d: Draft | null) => {
    if (d) drafts.current.set(draftKey, { ...d, updatedAt: entry.updated_at });
    else drafts.current.delete(draftKey);
  };
  const editButton = useRef<HTMLButtonElement>(null);
  const deleteButton = useRef<HTMLButtonElement>(null);
  const previous = useRef<"view" | "edit" | "confirm">("view");
  // Closing the editor or the confirmation puts focus back on the control that opened it.
  useEffect(() => {
    if (mode === "view" && previous.current === "edit") editButton.current?.focus();
    if (mode === "view" && previous.current === "confirm") deleteButton.current?.focus();
    previous.current = mode;
  }, [mode]);
  const own = mine && canWrite;
  const done = entry.done_at !== null;
  const run = async (work: () => Promise<void>) => {
    setError(null);
    try {
      await work();
    } catch (e) {
      setError(failure(e, "That did not work. Try again."));
    }
  };

  if (mode === "edit")
    return (
      <li className="jr-entry">
        <Editor
          projectId={projectId}
          idPrefix={draftKey}
          draft={liveDraft}
          onDraft={setDraft}
          initial={{
            kind: entry.kind,
            title: entry.title,
            body: entry.body_md,
            tags: entry.tags.join(", "),
          }}
          submitLabel="Save changes"
          busy={busy}
          onSubmit={async (v) => {
            await onSave({ title: v.title, body_md: v.body_md, tags: v.tags });
            setDraft(null);
            setMode("view");
          }}
          onCancel={() => {
            setDraft(null);
            setMode("view");
          }}
        />
      </li>
    );

  return (
    <li className="jr-entry" data-kind={entry.kind}>
      <article aria-labelledby={`jr-t-${entry.id}`}>
        <header className="jr-entry-head">
          <span className="app-pill" data-tone={KIND_TONE[entry.kind]}>
            {entry.kind}
          </span>
          <h3 id={`jr-t-${entry.id}`} className="jr-title">
            {entry.title}
          </h3>
          <p className="jr-meta app-muted">
            <time dateTime={entry.created_at}>{when(entry.created_at)}</time>
            <span aria-hidden="true"> · </span>
            <span>{author}</span>
          </p>
        </header>
        {entry.body_md ? (
          <div className="jr-md">
            <DocMarkdown
              markdown={entry.body_md}
              projectId={projectId}
              headingLevel={BODY_HEADING}
            />
          </div>
        ) : null}
        {entry.tags.length ? (
          <ul className="jr-tags" aria-label="Tags">
            {entry.tags.map((t) => (
              <li key={t}>
                <span className="app-pill">{t}</span>
              </li>
            ))}
          </ul>
        ) : null}
        {entry.kind === "plan" ? (
          own ? (
            <label className="jr-done">
              <input
                type="checkbox"
                checked={done}
                disabled={busy}
                onChange={(e) => void run(() => onDone(e.target.checked))}
              />
              Done
            </label>
          ) : (
            <p className="jr-done-state">
              <span className="app-pill" data-tone={done ? "green" : undefined}>
                {done ? "Done" : "Open"}
              </span>
            </p>
          )
        ) : null}
        {own ? (
          mode === "confirm" ? (
            <div className="jr-confirm" role="group" aria-label="Confirm delete">
              <p>Delete this entry? It is archived and no longer shown.</p>
              <div className="jr-actions">
                <button
                  type="button"
                  className="app-button"
                  data-variant="primary"
                  disabled={busy}
                  onClick={() => void run(onDelete)}
                >
                  Delete entry
                </button>
                <button
                  type="button"
                  className="app-button"
                  onClick={() => {
                    setMode("view");
                  }}
                >
                  Keep entry
                </button>
              </div>
            </div>
          ) : (
            <div className="jr-actions">
              <button
                ref={editButton}
                type="button"
                className="app-button app-button-s"
                aria-label={`Edit ${entry.title}`}
                onClick={() => {
                  setDraft({
                    kind: entry.kind,
                    title: entry.title,
                    body: entry.body_md,
                    tags: entry.tags.join(", "),
                  });
                  setMode("edit");
                }}
              >
                Edit
              </button>
              <button
                type="button"
                className="app-button app-button-s"
                ref={deleteButton}
                aria-label={`Delete ${entry.title}`}
                onClick={() => {
                  setMode("confirm");
                }}
              >
                Delete
              </button>
            </div>
          )
        ) : null}
        {error ? (
          <p role="alert" className="app-error">
            {error}
          </p>
        ) : null}
      </article>
    </li>
  );
}

export function JournalView({ api, projectId, selfId, ownerId, archived }: Props) {
  const [side, setSide] = useState<JournalSide>("human");
  const [kind, setKind] = useState<JournalKind | "all">("all");
  const [entries, setEntries] = useState<JournalEntry[]>([]);
  const [next, setNext] = useState<string | null>(null);
  const [state, setState] = useState<"loading" | "ready" | "error">("loading");
  const [loadError, setLoadError] = useState("");
  const [more, setMore] = useState(false);
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState("");
  const [role, setRole] = useState<MemberRole | null>(null);
  const [emails, setEmails] = useState<Record<string, string>>({});
  const request = useRef(0);
  const tabs = useRef<(HTMLButtonElement | null)[]>([]);
  // Unsaved composer and edit text, kept above the tab switch (not persisted across reloads).
  const drafts = useRef(new Map<string, Draft>());

  // The role decides whether the composer shows; the server decides what is allowed. Unknown role
  // (the role call failed): only the owner writes.
  useEffect(() => {
    let live = true;
    if (selfId === null) return;
    api.accessTokens(projectId).then(
      (r) => {
        if (live) setRole(r.your_role);
      },
      () => {
        if (live) setRole(ownerId === selfId ? "owner" : null);
      },
    );
    // Names for other authors: the member list is for owners and admins only, so this may fail.
    api.members(projectId).then(
      (m) => {
        if (live)
          setEmails(
            Object.fromEntries(m.members.flatMap((x) => (x.email ? [[x.user_id, x.email]] : []))),
          );
      },
      () => undefined,
    );
    return () => {
      live = false;
    };
  }, [api, projectId, selfId, ownerId]);

  const load = useCallback(
    async (cursor?: string) => {
      const mine = ++request.current;
      if (cursor) setMore(true);
      else setState("loading");
      try {
        const page = await api.journalList(projectId, {
          journal: side,
          ...(kind === "all" ? {} : { kind }),
          ...(cursor ? { cursor } : {}),
        });
        if (mine !== request.current) return;
        setEntries((old) => (cursor ? [...old, ...page.entries] : page.entries));
        setNext(page.next_cursor);
        setState("ready");
      } catch (e) {
        if (mine !== request.current) return;
        setLoadError(failure(e, "The journal could not be loaded."));
        setState("error");
      } finally {
        if (mine === request.current) setMore(false);
      }
    },
    [api, projectId, side, kind],
  );
  useEffect(() => {
    // Guests have no journal access: no request, only the sign-in note.
    if (selfId !== null) void load();
  }, [load, selfId]);
  const listHeading = useRef<HTMLHeadingElement>(null);

  const canWrite = selfId !== null && role !== null && WRITERS.includes(role) && !archived;
  const mutate = async (work: () => Promise<void>, message: string) => {
    setBusy(true);
    try {
      await work();
      setNotice(message);
    } finally {
      setBusy(false);
    }
  };
  const replace = (e: JournalEntry) => {
    setEntries((old) => old.map((x) => (x.id === e.id ? e : x)));
  };
  const authorOf = (e: JournalEntry) =>
    e.author_kind === "agent"
      ? "AI agent"
      : e.author_id === selfId
        ? "You"
        : (emails[e.author_id] ?? "A project member");

  if (selfId === null)
    return (
      <div className="jr-view">
        <p className="jr-note app-muted">Sign in to read the journal.</p>
      </div>
    );
  const onTabKey = (e: React.KeyboardEvent, index: number) => {
    const to =
      e.key === "ArrowRight"
        ? index + 1
        : e.key === "ArrowLeft"
          ? index - 1
          : e.key === "Home"
            ? 0
            : e.key === "End"
              ? SIDES.length - 1
              : null;
    if (to === null) return;
    e.preventDefault();
    const target = (to + SIDES.length) % SIDES.length;
    setSide(SIDES[target]?.side ?? "human");
    tabs.current[target]?.focus();
  };

  return (
    <div className="jr-view">
      <div className="jr-head">
        <div role="tablist" aria-label="Journals" className="jr-tabs">
          {SIDES.map((s, i) => (
            <button
              key={s.side}
              ref={(el) => {
                tabs.current[i] = el;
              }}
              type="button"
              role="tab"
              id={`jr-tab-${s.side}`}
              aria-selected={side === s.side}
              aria-controls="jr-panel"
              tabIndex={side === s.side ? 0 : -1}
              className="jr-tab"
              onClick={() => {
                setSide(s.side);
              }}
              onKeyDown={(e) => {
                onTabKey(e, i);
              }}
            >
              {s.label}
            </button>
          ))}
        </div>
        <label className="jr-filter">
          <span>Filter by kind</span>
          <select
            className="app-select"
            value={kind}
            onChange={(e) => {
              setKind(e.target.value as JournalKind | "all");
            }}
          >
            <option value="all">All kinds</option>
            {JOURNAL_KINDS.map((k) => (
              <option key={k} value={k}>
                {k}
              </option>
            ))}
          </select>
        </label>
      </div>

      <div id="jr-panel" role="tabpanel" aria-labelledby={`jr-tab-${side}`} className="jr-panel">
        {side === "human" ? (
          canWrite ? (
            <section aria-labelledby="jr-new" className="jr-composer">
              <h2 id="jr-new" className="jr-h2">
                New entry
              </h2>
              <Editor
                projectId={projectId}
                idPrefix="new"
                draft={drafts.current.get("new")}
                onDraft={(d) => {
                  if (d) drafts.current.set("new", d);
                  else drafts.current.delete("new");
                }}
                initial={{ title: "", body: "", tags: "" }}
                submitLabel="Add entry"
                busy={busy}
                onSubmit={(v) =>
                  mutate(async () => {
                    const created = await api.journalCreate(projectId, v);
                    if (kind === "all" || kind === created.kind)
                      setEntries((old) => [created, ...old]);
                  }, "Entry added.")
                }
              />
            </section>
          ) : (
            <p className="jr-note app-muted">
              {archived
                ? "This project is archived, so the journal is read-only."
                : "You have read-only access to the journal. Editors, admins and the owner can write."}
            </p>
          )
        ) : (
          <p className="jr-note app-muted">
            The AI journal is written by connected agents. It is read-only here.
          </p>
        )}

        <p role="status" aria-live="polite" className="sr-only">
          {notice}
        </p>
        <h2 ref={listHeading} tabIndex={-1} className="sr-only">
          {side === "ai" ? "AI" : "Human"} journal entries
        </h2>
        {state === "loading" ? <p className="app-muted">Loading entries…</p> : null}
        {state === "error" ? (
          <p role="alert" className="app-error">
            {loadError}{" "}
            <button type="button" className="app-button app-button-s" onClick={() => void load()}>
              Try again
            </button>
          </p>
        ) : null}
        {state === "ready" ? (
          entries.length ? (
            <ol
              className="jr-list"
              aria-label={`${side === "ai" ? "AI" : "Human"} journal entries, newest first`}
            >
              {entries.map((e) => (
                <Entry
                  key={e.id}
                  entry={e}
                  projectId={projectId}
                  mine={side === "human" && e.author_kind === "human" && e.author_id === selfId}
                  canWrite={canWrite}
                  author={authorOf(e)}
                  busy={busy}
                  drafts={drafts}
                  onSave={(v) =>
                    mutate(async () => {
                      replace(await api.journalUpdate(projectId, e.id, v));
                    }, "Entry saved.")
                  }
                  onDone={(done) =>
                    mutate(
                      async () => {
                        replace(await api.journalSetDone(projectId, e.id, done));
                      },
                      done ? "Marked done." : "Marked open.",
                    )
                  }
                  onDelete={() =>
                    mutate(async () => {
                      await api.journalDelete(projectId, e.id);
                      drafts.current.delete(`edit-${e.id}`);
                      setEntries((old) => old.filter((x) => x.id !== e.id));
                      requestAnimationFrame(() => listHeading.current?.focus());
                    }, "Entry deleted.")
                  }
                />
              ))}
            </ol>
          ) : (
            <p className="app-muted">
              {kind === "all" ? "No entries yet." : `No ${kind} entries.`}
            </p>
          )
        ) : null}
        {state === "ready" && next ? (
          <button
            type="button"
            className="app-button"
            disabled={more}
            onClick={() => void load(next)}
          >
            {more ? "Loading…" : "Load more"}
          </button>
        ) : null}
      </div>
    </div>
  );
}
