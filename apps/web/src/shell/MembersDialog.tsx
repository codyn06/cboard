import { useCallback, useEffect, useRef, useState, type SyntheticEvent } from "react";
import { ApiError, type ApiClient, type MemberRole, type Members } from "../lib/http.js";
import { Icon } from "./Icon.js";

type InviteRole = Exclude<MemberRole, "owner">;
const ROLE_LABEL: Record<MemberRole, string> = {
  owner: "Owner",
  admin: "Admin",
  editor: "Editor",
  viewer: "Viewer",
};

function problemOf(e: unknown): string {
  if (e instanceof ApiError && e.status === 403) {
    return "Only the project owner or an admin can manage members.";
  }
  if (e instanceof ApiError && e.code === "CONFLICT") return "That person is already a member.";
  if (e instanceof ApiError && e.code === "ACCOUNT_SETUP_FAILED") {
    return "The invitation was saved, but the sign-in account could not be set up. Revoke it and invite again.";
  }
  return e instanceof Error ? e.message : String(e);
}

/**
 * Share project (#29): owners and admins invite people by email with a role and remove members.
 * No email is sent and no sign-in link is handed out: the server sets up the invitee's account,
 * and the inviter tells them to sign in with GitHub or Google using the invited address.
 */
export function MembersDialog(props: {
  api: ApiClient;
  projectId: string;
  projectTitle: string;
  archived?: boolean;
  selfId: string | null;
  open: boolean;
  onClose: () => void;
}) {
  const { api, projectId, open } = props;
  const dialog = useRef<HTMLDialogElement>(null);
  const [data, setData] = useState<Members | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const [email, setEmail] = useState("");
  const [role, setRole] = useState<InviteRole>("editor");
  const [busy, setBusy] = useState(false);
  const [invited, setInvited] = useState<{ email: string; role: InviteRole } | null>(null);
  const message = useRef<HTMLTextAreaElement>(null);
  const [status, setStatus] = useState("");

  const load = useCallback(() => {
    api.members(projectId).then(
      (next) => {
        setData(next);
        setProblem(null);
      },
      (e: unknown) => {
        setData(null);
        setProblem(problemOf(e));
      },
    );
  }, [api, projectId]);

  useEffect(() => {
    const d = dialog.current;
    if (!d) return;
    if (open && !d.open) {
      d.showModal();
      setInvited(null);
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

  const onInvite = (e: SyntheticEvent) => {
    e.preventDefault();
    void act(async () => {
      const result = await api.invite(projectId, email.trim(), role);
      setEmail("");
      setInvited({ email: result.invitation.email, role });
      setStatus(`Invitation for ${result.invitation.email} created.`);
    });
  };

  const canInviteAdmin = data?.your_role === "owner";
  const inviteMessage = invited
    ? `You are invited to "${props.projectTitle}" on cboard as ${ROLE_LABEL[invited.role]}.\nOpen ${window.location.origin}/projects/${projectId}/graph and choose Continue with GitHub or Continue with Google using ${invited.email}. Your access starts when you first sign in.`
    : "";
  const copyMessage = async () => {
    try {
      await navigator.clipboard.writeText(inviteMessage);
    } catch {
      // Clipboard API unavailable (insecure origin or denied): copy the selected text instead.
      const area = message.current;
      area?.select();
      // eslint-disable-next-line @typescript-eslint/no-deprecated -- only fallback without the Clipboard API
      if (!area || !document.execCommand("copy")) {
        setStatus("Copy failed. Select the message and copy it manually.");
        return;
      }
    }
    setStatus("Invite message copied.");
  };
  // Owner changes anyone but the owner; an admin only editor/viewer, and never grants admin.
  const canChangeRole = (target: MemberRole, id: string) =>
    (data?.your_role === "owner" || data?.your_role === "admin") &&
    id !== props.selfId &&
    !props.archived &&
    target !== "owner" &&
    (target !== "admin" || data.your_role === "owner");
  const canRemove = (target: MemberRole) =>
    target !== "owner" && (target !== "admin" || data?.your_role === "owner");

  return (
    <dialog
      ref={dialog}
      className="app-dialog app-members"
      aria-labelledby="members-title"
      onClose={props.onClose}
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
      <h2 id="members-title">Share “{props.projectTitle}”</h2>
      {problem ? (
        <p role="alert" className="app-error">
          {problem}
        </p>
      ) : null}
      {data ? (
        <>
          {props.archived ? (
            <p className="note">
              This project is archived, so invitations cannot be created. Restore it to invite
              people.
            </p>
          ) : (
            <form onSubmit={onInvite} aria-label="Invite by email" className="app-invite">
              <label htmlFor="invite-email">
                Email
                <input
                  id="invite-email"
                  type="email"
                  autoComplete="off"
                  required
                  value={email}
                  onChange={(e) => {
                    setEmail(e.target.value);
                  }}
                />
              </label>
              <label htmlFor="invite-role">
                Role
                <select
                  id="invite-role"
                  className="app-select"
                  value={role}
                  onChange={(e) => {
                    setRole(e.target.value as InviteRole);
                  }}
                >
                  <option value="viewer">Viewer: can read</option>
                  <option value="editor">Editor: can edit boards</option>
                  {canInviteAdmin ? <option value="admin">Admin: can also invite</option> : null}
                </select>
              </label>
              <button type="submit" disabled={busy}>
                {busy ? "Inviting…" : "Invite"}
              </button>
            </form>
          )}
          {invited ? (
            <div className="app-invite-link">
              <p className="note">
                Tell {invited.email} to open cboard and choose <strong>Continue with GitHub</strong>{" "}
                or <strong>Continue with Google</strong> using this email address. Their access
                starts when they first sign in. No email is sent; copy this message and send it
                yourself.
              </p>
              <label htmlFor="invite-message">Invite message</label>
              <textarea
                id="invite-message"
                ref={message}
                readOnly
                rows={4}
                value={inviteMessage}
                onFocus={(e) => {
                  e.currentTarget.select();
                }}
              />
              <button
                type="button"
                className="app-button app-button-s"
                onClick={() => {
                  void copyMessage();
                }}
              >
                Copy
              </button>
            </div>
          ) : null}
          <p role="status" className="app-muted app-members-status">
            {status}
          </p>

          <h3>Members</h3>
          <ul className="app-member-list">
            {data.members.map((m) => (
              <li key={m.user_id}>
                <span className="app-member-who">
                  {m.email ?? `${m.user_id.slice(0, 8)}…`}
                  {m.user_id === props.selfId ? <span className="app-muted"> (you)</span> : null}
                </span>
                {canChangeRole(m.role, m.user_id) ? (
                  <select
                    className="app-select"
                    aria-label={`Change role of ${m.email ?? "this member"}`}
                    value={m.role}
                    disabled={busy}
                    onChange={(e) => {
                      const next = e.target.value as InviteRole;
                      const who = m.email ?? "this member";
                      void act(async () => {
                        await api.setMemberRole(projectId, m.user_id, next);
                        setStatus(`${who} is now ${ROLE_LABEL[next]}.`);
                      });
                    }}
                  >
                    <option value="viewer">Viewer</option>
                    <option value="editor">Editor</option>
                    {canInviteAdmin ? <option value="admin">Admin</option> : null}
                  </select>
                ) : (
                  <span className="app-pill">{ROLE_LABEL[m.role]}</span>
                )}
                {canRemove(m.role) && m.user_id !== props.selfId ? (
                  <button
                    type="button"
                    className="app-button app-button-s"
                    disabled={busy}
                    onClick={() => {
                      const who = m.email ?? "this member";
                      if (!window.confirm(`Remove ${who} from this project?`)) return;
                      void act(async () => {
                        await api.removeMember(projectId, m.user_id);
                        setStatus(`${who} removed.`);
                      });
                    }}
                  >
                    Remove
                  </button>
                ) : null}
              </li>
            ))}
          </ul>

          {data.invitations.length ? (
            <>
              <h3>Pending invitations</h3>
              <ul className="app-member-list">
                {data.invitations.map((inv) => (
                  <li key={inv.id}>
                    <span className="app-member-who">{inv.email}</span>
                    <span className="app-pill">{ROLE_LABEL[inv.role]}</span>
                    {inv.role !== "admin" || canInviteAdmin ? (
                      <button
                        type="button"
                        className="app-button app-button-s"
                        disabled={busy}
                        onClick={() => {
                          void act(async () => {
                            await api.revokeInvitation(projectId, inv.id);
                            setStatus(`Invitation for ${inv.email} revoked.`);
                          });
                        }}
                      >
                        Revoke
                      </button>
                    ) : null}
                  </li>
                ))}
              </ul>
            </>
          ) : null}
        </>
      ) : problem ? null : (
        <p className="app-muted">Loading members…</p>
      )}
    </dialog>
  );
}
