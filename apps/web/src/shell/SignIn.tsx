import { useState, type SyntheticEvent } from "react";
import { ApiError, type ApiClient, type AuthConfig, type Session } from "../lib/http.js";
import {
  forgetSupabaseSession,
  sendMagicLink,
  signInWithPassword,
  signInWithProvider,
  type Provider,
} from "../lib/supabase.js";
import { Login } from "../ui/Login.js";

/** Plain-language text for a failed exchange (shared with the callback page). */
export function signInProblem(error: unknown): string {
  if (error instanceof ApiError && error.code === "NOT_INVITED") {
    return "This account has not been invited to cboard. Ask a project owner for an invitation, then sign in with the invited email address.";
  }
  if (error instanceof ApiError && error.code === "INVALID_TOKEN") {
    return "The sign-in could not be verified. Please try again.";
  }
  return error instanceof Error ? error.message : String(error);
}

type Busy = null | Provider | "password" | "link";

/**
 * Sign-in for the hosted site (#29): GitHub or Google; email + password and emailed links only when the server enables them
 * (CBOARD_AUTH_EMAIL_SIGNIN=1, needs SMTP).
 * Invite-only: accounts are created by invitation, never here. In development (no Supabase
 * config) the development form is shown instead.
 */
export function SignIn(props: {
  api: ApiClient;
  config: AuthConfig | null;
  onSession: (session: Session) => void;
  /** The OAuth consent page (#34) needs the Supabase session after sign-in; others drop it. */
  keepSupabaseSession?: boolean;
}) {
  const { api, config } = props;
  const [email, setEmail] = useState("");
  const [password, setPassword] = useState("");
  const [busy, setBusy] = useState<Busy>(null);
  const [error, setError] = useState<string | null>(null);
  const [sent, setSent] = useState<string | null>(null);

  if (!config) return <Login api={api} onSession={props.onSession} />;

  const run = async (kind: Busy, work: () => Promise<void>) => {
    setBusy(kind);
    setError(null);
    setSent(null);
    try {
      await work();
    } catch (e) {
      setError(signInProblem(e));
    } finally {
      setBusy(null);
    }
  };

  const onPassword = (e: SyntheticEvent) => {
    e.preventDefault();
    void run("password", async () => {
      const token = await signInWithPassword(config, email.trim(), password);
      try {
        props.onSession(await api.exchange(token));
      } finally {
        if (!props.keepSupabaseSession) await forgetSupabaseSession(config);
      }
      setPassword("");
    });
  };

  const onLink = () => {
    if (!email.trim()) {
      setError("Enter your email address first.");
      document.getElementById("signin-email")?.focus();
      return;
    }
    void run("link", async () => {
      await sendMagicLink(config, email.trim());
      setSent(email.trim());
    });
  };

  return (
    <div className="app-signin">
      <h2>Sign in to cboard</h2>
      <p className="note">cboard is invite-only. Use the email address you were invited with.</p>
      <div className="app-signin-providers">
        {(["github", "google"] as const).map((provider) => (
          <button
            key={provider}
            type="button"
            className="app-button"
            disabled={busy !== null}
            aria-busy={busy === provider}
            onClick={() => {
              void run(provider, () => signInWithProvider(config, provider));
            }}
          >
            {busy === provider
              ? "Opening…"
              : `Continue with ${provider === "github" ? "GitHub" : "Google"}`}
          </button>
        ))}
      </div>
      {config.email_signin ? (
        <>
          <p className="app-signin-or">
            <span>or</span>
          </p>
          <form onSubmit={onPassword} aria-label="Sign in with email">
            <label htmlFor="signin-email">
              Email
              <input
                id="signin-email"
                type="email"
                autoComplete="email"
                required
                value={email}
                onChange={(e) => {
                  setEmail(e.target.value);
                }}
              />
            </label>
            <label htmlFor="signin-password">
              Password
              <input
                id="signin-password"
                type="password"
                autoComplete="current-password"
                value={password}
                onChange={(e) => {
                  setPassword(e.target.value);
                }}
              />
            </label>
            <div className="app-signin-actions">
              <button type="submit" disabled={busy !== null || !password}>
                {busy === "password" ? "Signing in…" : "Sign in"}
              </button>
              <button
                type="button"
                className="app-button"
                disabled={busy !== null}
                onClick={onLink}
              >
                {busy === "link" ? "Sending…" : "Email me a sign-in link"}
              </button>
            </div>
          </form>
        </>
      ) : null}
      {error ? (
        <p role="alert" className="app-error">
          {error}
        </p>
      ) : null}
      {config.email_signin && sent ? (
        <p role="status" className="note">
          If {sent} has been invited, a sign-in link is on its way. Open it on this device.
        </p>
      ) : null}
      {config.dev_login ? (
        <details className="app-signin-dev">
          <summary>Development sign-in</summary>
          <Login api={api} onSession={props.onSession} />
        </details>
      ) : null}
    </div>
  );
}
