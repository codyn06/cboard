import { useCallback, useEffect, useRef, useState } from "react";
import type { AgentToken, ProjectDetail, Role, User } from "../shared/types";
import { api } from "./api";

const ROLES: Role[] = ["owner", "admin", "editor", "viewer"];

function fallbackCopy(text: string): boolean {
  const ta = document.createElement("textarea");
  ta.value = text;
  ta.style.position = "fixed";
  ta.style.opacity = "0";
  document.body.appendChild(ta);
  ta.select();
  let ok: boolean;
  try {
    // eslint-disable-next-line @typescript-eslint/no-deprecated -- only fallback for insecure origins without navigator.clipboard
    ok = document.execCommand("copy");
  } catch {
    ok = false;
  }
  ta.remove();
  return ok;
}

/** Resolves true when the text was copied; false when every method failed. */
async function copyText(text: string): Promise<boolean> {
  // navigator.clipboard is undefined on insecure origins (non-localhost http).
  const clip = (navigator as { clipboard?: Clipboard }).clipboard;
  if (clip) {
    try {
      await clip.writeText(text);
      return true;
    } catch {
      return fallbackCopy(text);
    }
  }
  return fallbackCopy(text);
}

interface Props {
  detail: ProjectDetail;
  onChange: (d: ProjectDetail) => void;
  onClose: () => void;
}

export function ShareDialog({ detail, onChange, onClose }: Props) {
  const id = detail.project.id;
  const [users, setUsers] = useState<User[]>([]);
  const [tokens, setTokens] = useState<AgentToken[]>([]);
  const [label, setLabel] = useState("");
  const [error, setError] = useState("");
  const [copied, setCopied] = useState("");
  const [meId, setMeId] = useState("");
  const copyTimer = useRef<number | undefined>(undefined);
  useEffect(
    () => () => {
      window.clearTimeout(copyTimer.current);
    },
    [],
  );

  const fail = (e: unknown): void => {
    setError(e instanceof Error ? e.message : String(e));
  };
  const reload = useCallback(() => {
    api.tokens(id).then(
      (r) => {
        setTokens(r.tokens);
      },
      (e: unknown) => {
        setError(e instanceof Error ? e.message : String(e));
      },
    );
  }, [id]);
  useEffect(() => {
    api.me().then(
      (r) => {
        setMeId(r.user?.id ?? "");
      },
      () => undefined,
    );
    api.users().then(
      (r) => {
        setUsers(r.users);
      },
      (e: unknown) => {
        setError(e instanceof Error ? e.message : String(e));
      },
    );
    reload();
  }, [reload]);

  const memberRole = (userId: string): Role | "" =>
    detail.members.find((m) => m.userId === userId)?.role ?? "";
  const snippet = (t: string): string =>
    `claude mcp add --transport http cboard ${location.origin}/mcp --header "Authorization: Bearer ${t}"`;
  const doCopy = (key: string, text: string): void => {
    void copyText(text).then((ok) => {
      setCopied(ok ? key : `failed:${key}`);
      window.clearTimeout(copyTimer.current);
      copyTimer.current = window.setTimeout(() => {
        setCopied("");
      }, 1500);
    });
  };
  const active = tokens.filter((t) => !t.revokedAt);

  return (
    <div className="modal-backdrop" onClick={onClose}>
      <div
        className="modal"
        role="dialog"
        aria-label="Share project"
        onClick={(e) => {
          e.stopPropagation();
        }}
      >
        <div className="modal-head">
          <h2>Share {detail.project.name}</h2>
          <button onClick={onClose} aria-label="Close">
            Close
          </button>
        </div>
        {error && <p className="error">{error}</p>}

        <h3>Visibility</h3>
        <div className="row">
          <select
            aria-label="Visibility"
            value={detail.project.visibility}
            onChange={(e) => {
              api.setVisibility(id, e.target.value as "private" | "public").then(onChange, fail);
            }}
          >
            <option value="private">private</option>
            <option value="public">public (read-only for non-members)</option>
          </select>
        </div>

        <h3>Members</h3>
        <ul className="plain">
          {users.map((u) => (
            <li key={u.id} className="row">
              <span className="dot" style={{ background: u.color }} />
              <span className="grow">{u.name}</span>
              <select
                aria-label={`Role for ${u.name}`}
                value={memberRole(u.id)}
                onChange={(e) => {
                  if (
                    u.id === meId &&
                    memberRole(u.id) === "owner" &&
                    e.target.value !== "owner" &&
                    !window.confirm(
                      "You are demoting yourself from owner. You may lose the ability to manage sharing. Continue?",
                    )
                  ) {
                    e.target.value = "owner";
                    return;
                  }
                  api.setMember(id, u.id, e.target.value as Role).then(onChange, fail);
                }}
              >
                {memberRole(u.id) === "" && <option value="">not a member</option>}
                {ROLES.map((r) => (
                  <option key={r} value={r}>
                    {r}
                  </option>
                ))}
              </select>
            </li>
          ))}
        </ul>

        <h3>Agent tokens</h3>
        <form
          className="row"
          onSubmit={(e) => {
            e.preventDefault();
            if (!label.trim()) return;
            api.createToken(id, label.trim()).then(() => {
              setLabel("");
              reload();
            }, fail);
          }}
        >
          <input
            className="grow"
            placeholder="Token label"
            value={label}
            onChange={(e) => {
              setLabel(e.target.value);
            }}
          />
          <button type="submit">Create token</button>
        </form>
        <ul className="plain">
          {active.map((t) => (
            <li key={t.id} className="token">
              <div className="row">
                <strong className="grow">{t.label}</strong>
                <button
                  onClick={() => {
                    doCopy(t.id, t.token);
                  }}
                >
                  {copied === t.id
                    ? "Copied"
                    : copied === `failed:${t.id}`
                      ? "Copy failed"
                      : "Copy token"}
                </button>
                <button
                  onClick={() => {
                    api.revokeToken(id, t.id).then(reload, fail);
                  }}
                >
                  Revoke
                </button>
              </div>
              <code className="mono">{t.token}</code>
              <div className="row">
                <code className="mono grow snippet">{snippet(t.token)}</code>
                <button
                  onClick={() => {
                    doCopy(`${t.id}-cmd`, snippet(t.token));
                  }}
                >
                  {copied === `${t.id}-cmd`
                    ? "Copied"
                    : copied === `failed:${t.id}-cmd`
                      ? "Copy failed"
                      : "Copy command"}
                </button>
              </div>
            </li>
          ))}
          {active.length === 0 && <li className="muted">No active tokens.</li>}
        </ul>
      </div>
    </div>
  );
}
