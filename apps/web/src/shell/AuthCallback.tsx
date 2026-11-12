import { useEffect, useMemo, useRef, useState } from "react";
import { ApiClient } from "../lib/http.js";
import { completeRedirect, forgetSupabaseSession } from "../lib/supabase.js";
import { afterSignInPath, forgetCode } from "../device/code.js";
import { signInProblem } from "./SignIn.js";
import "./tokens.css";
import "./shell.css";

/**
 * /auth/callback: where Supabase returns after GitHub/Google, an emailed link or an invitation
 * link. Exchanges the access token for the cboard session cookie, then goes home.
 */
export function AuthCallback() {
  const api = useMemo(() => new ApiClient(), []);
  const [problem, setProblem] = useState<string | null>(null);
  const started = useRef(false);

  useEffect(() => {
    if (started.current) return;
    started.current = true;
    const href = window.location.href;
    // Tokens and codes in the address bar are credentials: clear them right away.
    window.history.replaceState(null, "", "/auth/callback");
    void (async () => {
      const config = await api.authConfig();
      if (!config) throw new Error("Sign-in is not configured on this server.");
      try {
        const token = await completeRedirect(config, href);
        await api.exchange(token);
      } finally {
        await forgetSupabaseSession(config);
      }
      // A device login waiting for sign-in (#132) resumes where it left off.
      const next = afterSignInPath();
      forgetCode();
      window.location.replace(next);
    })().catch((e: unknown) => {
      setProblem(signInProblem(e));
    });
  }, [api]);

  return (
    <main className="app-empty app-callback">
      {problem ? (
        <>
          <h1>Sign-in did not finish</h1>
          <p role="alert" className="app-error">
            {problem}
          </p>
          <a className="app-button" href="/">
            Back to cboard
          </a>
        </>
      ) : (
        <>
          <h1>Signing you in…</h1>
          <p className="app-muted" role="status">
            One moment.
          </p>
        </>
      )}
    </main>
  );
}
