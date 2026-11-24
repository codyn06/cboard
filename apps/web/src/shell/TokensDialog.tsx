import { useCallback, useEffect, useRef, useState, type SyntheticEvent } from "react";
import {
  ApiError,
  type AccessToken,
  type ApiClient,
  type MemberRole,
  type TokenScope,
} from "../lib/http.js";
import { Icon } from "./Icon.js";
import { OAuthConnections } from "./OAuthConnections.js";

const SCOPES: { scope: TokenScope; label: string; write: boolean }[] = [
  { scope: "graph:read", label: "Read the graph", write: false },
  { scope: "graph:contribute", label: "Submit graph contributions", write: true },
  { scope: "graph:context", label: "Sync code context", write: true },
  { scope: "board:read", label: "Read boards", write: false },
  { scope: "board:write", label: "Edit the AI board", write: true },
];
const LIFETIMES = [7, 30, 90] as const;
const STATUS_TONE: Record<AccessToken["status"], string> = {
  active: "green",
  expired: "amber",
  revoked: "red",
};

function problemOf(e: unknown): string {
  if (e instanceof ApiError && e.status === 403) {
    return "Your role in this project does not allow that.";
  }
  if (e instanceof ApiError && e.code === "CONFLICT") {
    return "You have too many active tokens here. Revoke one first.";
  }
  return e instanceof Error ? e.message : String(e);
}

const day = (iso: string) => new Date(iso).toLocaleDateString();

/**
 * Agent tokens (#33): a member issues personal access tokens for agents (MCP clients) in this
 * project, sees the secret once, and lists or revokes their own tokens. Viewers get read scopes
 * only; the server enforces the same rule.
 */
export function TokensDialog(props: {
  api: ApiClient;
  projectId: string;
  projectTitle: string;
  archived?: boolean;
  open: boolean;
  onClose: () => void;
}) {
  const { api, projectId, open } = props;
  const dialog = useRef<HTMLDialogElement>(null);
  const [role, setRole] = useState<MemberRole | null>(null);
  const [tokens, setTokens] = useState<AccessToken[] | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const [label, setLabel] = useState("");
  const [scopes, setScopes] = useState<TokenScope[]>(["graph:read"]);
  const [days, setDays] = useState<number>(30);
  const [busy, setBusy] = useState(false);
  const [secret, setSecret] = useState<string | null>(null);
  const [status, setStatus] = useState("");

  const load = useCallback(() => {
    api.accessTokens(projectId).then(
      (next) => {
        setRole(next.your_role);
        setTokens(next.tokens);
        setProblem(null);
      },
      (e: unknown) => {
        setTokens(null);
        setProblem(problemOf(e));
      },
    );
  }, [api, projectId]);

  useEffect(() => {
    const d = dialog.current;
    if (!d) return;
    if (open && !d.open) {
      d.showModal();
      setSecret(null);
      setStatus("");
      load();
    } else if (!open && d.open) d.close();
  }, [open, load]);

  const act = async (work: () => Promise<void>) => {
    setBusy(true);
    setProblem(null);
    try {
      await work();
    } catch (e) {
      setProblem(problemOf(e));
    } finally {
      setBusy(false);
      load();
    }
  };

  const canWrite = role === "owner" || role === "admin" || role === "editor";
  const offered = SCOPES.filter((s) => canWrite || !s.write);

  const onCreate = (e: SyntheticEvent) => {
    e.preventDefault();
    if (!scopes.length) {
      setProblem("Choose at least one scope.");
      return;
    }
    void act(async () => {
      const issued = await api.issueAccessToken(projectId, { label: label.trim(), scopes, days });
      setSecret(issued.token);
      setLabel("");
      setStatus(`Token “${issued.label}” created. Copy it now: it is not shown again.`);
    });
  };

  const copy = async () => {
    if (!secret) return;
    try {
      await navigator.clipboard.writeText(secret);
      setStatus("Token copied.");
    } catch {
      setStatus("Copy failed: select the token and copy it by hand.");
    }
  };

  return (
    <dialog
      ref={dialog}
      className="app-dialog app-members app-tokens"
      aria-labelledby="tokens-title"
      onClose={() => {
        setSecret(null);
        props.onClose();
      }}
      onClick={(e) => {
        if (e.target === e.currentTarget) e.currentTarget.close();
      }}
    >
      <button
        type="button"
        className="app-icon-button app-dialog-close"
        aria-label="Close"
        onClick={() => dialog.current?.close()}
      >
        <Icon name="close" />
      </button>
      <h2 id="tokens-title">Agent tokens for “{props.projectTitle}”</h2>
      <p className="note">
        An agent uses a token as <code>Authorization: Bearer …</code> on <code>/mcp</code>. It acts
        as you, in this project only, with the scopes you choose.
      </p>
      {problem ? (
        <p role="alert" className="app-error">
          {problem}
        </p>
      ) : null}
      {tokens ? (
        <>
          {secret ? (
            <div className="app-invite-link app-token-secret">
              <p className="note">
                Copy this token now. It is shown once; cboard stores only a hash of it.
              </p>
              <input
                aria-label="New token"
                readOnly
                value={secret}
                onFocus={(e) => {
                  e.currentTarget.select();
                }}
              />
              <button type="button" className="app-button" onClick={() => void copy()}>
                Copy
              </button>
            </div>
          ) : null}
          {props.archived ? (
            <p className="note">
              This project is archived, so new tokens cannot be created. Restore it first. Existing
              tokens can still be revoked.
            </p>
          ) : (
            <form onSubmit={onCreate} aria-label="Create a token" className="app-token-form">
              <label htmlFor="token-label">
                Name
                <input
                  id="token-label"
                  autoComplete="off"
                  required
                  maxLength={100}
                  placeholder="e.g. laptop Claude Code"
                  value={label}
                  onChange={(e) => {
                    setLabel(e.target.value);
                  }}
                />
              </label>
              <fieldset className="app-token-scopes">
                <legend>Scopes</legend>
                {offered.map((s) => (
                  <label key={s.scope} className="app-check">
                    <input
                      type="checkbox"
                      checked={scopes.includes(s.scope)}
                      onChange={(e) => {
                        const on = e.target.checked;
                        setScopes((prev) =>
                          on ? [...prev, s.scope] : prev.filter((x) => x !== s.scope),
                        );
                      }}
                    />
                    <span>
                      {s.label} <code className="app-muted">{s.scope}</code>
                    </span>
                  </label>
                ))}
                {!canWrite ? (
                  <p className="note">As a viewer you can create read-only tokens.</p>
                ) : null}
              </fieldset>
              <label htmlFor="token-days">
                Expires after
                <select
                  id="token-days"
                  className="app-select"
                  value={days}
                  onChange={(e) => {
                    setDays(Number(e.target.value));
                  }}
                >
                  {LIFETIMES.map((d) => (
                    <option key={d} value={d}>
                      {d} days
                    </option>
                  ))}
                </select>
              </label>
              <button type="submit" disabled={busy}>
                {busy ? "Creating…" : "Create token"}
              </button>
            </form>
          )}
          <p role="status" className="app-muted app-members-status">
            {status}
          </p>

          <h3>Your tokens</h3>
          {tokens.length ? (
            <ul className="app-member-list">
              {tokens.map((t) => (
                <li key={t.id}>
                  <span className="app-member-who">
                    {t.label}
                    <span className="app-muted app-token-meta">
                      {" "}
                      {t.scopes.join(", ")} ·{" "}
                      {t.status === "active"
                        ? `expires ${day(t.expires_at)}`
                        : t.status === "expired"
                          ? `expired ${day(t.expires_at)}`
                          : `revoked ${day(t.revoked_at ?? t.expires_at)}`}
                    </span>
                  </span>
                  <span className="app-pill" data-tone={STATUS_TONE[t.status]}>
                    {t.status}
                  </span>
                  {t.status === "active" ? (
                    <button
                      type="button"
                      className="app-button app-button-s"
                      disabled={busy}
                      onClick={() => {
                        if (!window.confirm(`Revoke “${t.label}”? Agents using it stop at once.`)) {
                          return;
                        }
                        void act(async () => {
                          await api.revokeAccessToken(projectId, t.id);
                          setStatus(`Token “${t.label}” revoked.`);
                        });
                      }}
                    >
                      Revoke
                    </button>
                  ) : null}
                </li>
              ))}
            </ul>
          ) : (
            <p className="app-muted">No tokens yet.</p>
          )}
          <OAuthConnections api={api} projectId={projectId} open={open} />
        </>
      ) : problem ? null : (
        <p className="app-muted">Loading tokens…</p>
      )}
    </dialog>
  );
}
