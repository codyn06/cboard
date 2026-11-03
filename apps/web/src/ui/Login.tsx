import { useState } from "react";
import type { ApiClient, Session } from "../lib/http.js";

/**
 * Development-only sign-in: the API mints a session cookie for an existing human member when
 * given the dev mint token (packages/api README). There is no password, SSO or production login.
 */
export function Login(props: { api: ApiClient; onSession: (session: Session) => void }) {
  const [principal, setPrincipal] = useState(
    new URLSearchParams(window.location.search).get("principal_id") ?? "",
  );
  const [token, setToken] = useState("");
  const [error, setError] = useState<string | null>(null);
  return (
    <form
      aria-label="Development sign-in"
      onSubmit={(e) => {
        e.preventDefault();
        setError(null);
        props.api.devLogin(principal.trim(), token).then(props.onSession, (err: unknown) => {
          setError(err instanceof Error ? err.message : String(err));
        });
      }}
    >
      <h2>Sign in (development session)</h2>
      <p className="note">
        Development only. This is not production authentication: there is no password, SSO or MFA.
      </p>
      <label>
        Principal id
        <input
          value={principal}
          onChange={(e) => {
            setPrincipal(e.target.value);
          }}
        />
      </label>
      <label>
        Dev mint token
        <input
          type="password"
          value={token}
          onChange={(e) => {
            setToken(e.target.value);
          }}
        />
      </label>
      <button type="submit">Sign in</button>
      {error ? (
        <p role="alert" className="problem">
          {error}
        </p>
      ) : null}
    </form>
  );
}
