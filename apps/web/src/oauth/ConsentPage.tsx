import { useEffect, useMemo, useState, type SyntheticEvent } from "react";
import { ApiClient, type AuthConfig, type DeviceProject, type TokenScope } from "../lib/http.js";
import {
  authorizationDetails,
  decideAuthorization,
  forgetOAuthConsents,
  hasSupabaseSession,
  forgetSupabaseSession,
  type ConsentDetails,
} from "../lib/supabase.js";
import { SignIn } from "../shell/SignIn.js";
import {
  CONSENT_SCOPES,
  canWrite,
  forgetConsent,
  normalizeAuthorizationId,
  redirectAllowed,
  rememberConsent,
} from "./consent.js";
import "../shell/tokens.css";
import "../shell/shell.css";
import "../device/device.css";

const ROLE_LABEL = { owner: "Owner", admin: "Admin", editor: "Editor", viewer: "Viewer" } as const;

type Stage =
  | { state: "loading" }
  | { state: "out"; config: AuthConfig | null }
  | { state: "ready"; config: AuthConfig; details: ConsentDetails; projects: DeviceProject[] }
  | { state: "known"; config: AuthConfig }
  | { state: "done"; denied: boolean }
  | { state: "forgotten" };

/**
 * /oauth/consent: where the Supabase OAuth server sends a person to approve an MCP client (#34).
 * The page needs two sessions: cboard's (to store the grant) and Supabase's (to answer the OAuth
 * server). Rights are chosen here, in cboard: one project and graph scopes. The client's token
 * only says who the person is; the grant stored here limits what it can do.
 */
export function ConsentPage() {
  const api = useMemo(() => new ApiClient(), []);
  const [id] = useState(() =>
    normalizeAuthorizationId(new URLSearchParams(window.location.search).get("authorization_id")),
  );
  const [stage, setStage] = useState<Stage>({ state: "loading" });
  const [fatal, setFatal] = useState<string | null>(
    id ? null : "This link is missing its request. Start the connection again from your app.",
  );
  const [attempt, setAttempt] = useState(0);

  useEffect(() => {
    if (!id) return;
    rememberConsent(id);
    void (async () => {
      try {
        const cboard = await api.session();
        const config = await api.authConfig();
        if (!cboard || !config || !(await hasSupabaseSession(config))) {
          setStage({ state: "out", config });
          return;
        }
        const found = await authorizationDetails(config, id);
        if ("redirect" in found) {
          setStage({ state: "known", config });
          return;
        }
        setStage({
          state: "ready",
          config,
          details: found.details,
          projects: await api.deviceProjects(),
        });
      } catch (e) {
        setFatal(e instanceof Error ? e.message : String(e));
      }
    })();
  }, [api, id, attempt]);

  return (
    <main className="app-empty app-device">
      <h1>Connect an app to cboard</h1>
      {fatal ? (
        <p role="alert" className="app-error">
          {fatal}
        </p>
      ) : stage.state === "loading" ? (
        <p className="app-muted" role="status">
          One moment.
        </p>
      ) : stage.state === "out" ? (
        stage.config ? (
          <>
            <p className="note">
              Sign in to review this request. If sign-in opens in another tab, come back here when
              you are done.
            </p>
            <SignIn
              api={api}
              config={stage.config}
              keepSupabaseSession
              onSession={() => {
                setAttempt((n) => n + 1);
              }}
            />
          </>
        ) : (
          <p role="alert" className="app-error">
            Sign-in is not configured on this server, so apps cannot connect with OAuth.
          </p>
        )
      ) : stage.state === "known" ? (
        <Known
          config={stage.config}
          onForgotten={() => {
            forgetConsent();
            setStage({ state: "forgotten" });
          }}
        />
      ) : stage.state === "forgotten" ? (
        <p role="status" className="app-device-result">
          Earlier approvals were removed. Start the connection again from your app.
        </p>
      ) : stage.state === "done" ? (
        <p role="status" className="app-device-result">
          {stage.denied
            ? "Request denied. Nothing was shared."
            : "Approved. Returning to your app…"}
        </p>
      ) : (
        <Decide
          api={api}
          id={id ?? ""}
          stage={stage}
          onDone={(denied) => {
            setStage({ state: "done", denied });
          }}
        />
      )}
    </main>
  );
}

/** Supabase already holds a consent for this client but cboard has no connection for it. */
function Known(props: { config: AuthConfig; onForgotten: () => void }) {
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  return (
    <>
      <p className="note">
        This app was approved before, but cboard has no active connection for it (it may have
        expired or been revoked). Remove the earlier approval, then start the connection again.
      </p>
      {problem ? (
        <p role="alert" className="app-error">
          {problem}
        </p>
      ) : null}
      <button
        type="button"
        disabled={busy}
        onClick={() => {
          setBusy(true);
          forgetOAuthConsents(props.config).then(props.onForgotten, (e: unknown) => {
            setProblem(e instanceof Error ? e.message : String(e));
            setBusy(false);
          });
        }}
      >
        {busy ? "Working…" : "Remove earlier approval"}
      </button>
    </>
  );
}

function Decide(props: {
  api: ApiClient;
  id: string;
  stage: Extract<Stage, { state: "ready" }>;
  onDone: (denied: boolean) => void;
}) {
  const { api, id } = props;
  const { config, details, projects } = props.stage;
  const [choice, setChoice] = useState(projects[0]?.id ?? "");
  const [scopes, setScopes] = useState<TokenScope[]>(["graph:read"]);
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const picked = projects.find((p) => p.id === choice) ?? null;
  const offered = CONSENT_SCOPES.filter((s) => picked && (canWrite(picked.role) || !s.write));

  const leave = async (denied: boolean) => {
    const target = await decideAuthorization(config, id, !denied);
    if (!redirectAllowed(target, details.redirect_uri)) {
      throw new Error("The OAuth server returned an unexpected address, so nothing was followed.");
    }
    forgetConsent();
    await forgetSupabaseSession(config);
    props.onDone(denied);
    window.location.assign(target);
  };
  const act = async (work: () => Promise<void>) => {
    if (busy) return;
    setBusy(true);
    setProblem(null);
    try {
      await work();
    } catch (e) {
      setProblem(e instanceof Error ? e.message : String(e));
      setBusy(false);
    }
  };

  const onApprove = (e: SyntheticEvent) => {
    e.preventDefault();
    if (!picked || scopes.length === 0) {
      setProblem("Choose a project and at least one permission.");
      return;
    }
    void act(async () => {
      // The grant first: if cboard refuses, the OAuth server is never told the person approved.
      const created = await api.createOAuthConnection({
        client_id: details.client.id,
        client_name: details.client.name,
        project_id: picked.id,
        scopes,
      });
      try {
        await leave(false);
      } catch (e) {
        // Nothing was approved at the OAuth server, so do not leave a live grant behind.
        await api.revokeOAuthConnection(created.id).catch(() => undefined);
        throw e;
      }
    });
  };

  return (
    <>
      <p>
        <strong>{details.client.name}</strong> wants to connect to your cboard account.
      </p>
      <p className="note">
        Client ID: <code>{details.client.id}</code>
      </p>
      <p className="note">
        After approval you return to <code>{details.redirect_uri}</code>. Only approve apps you
        recognise.
      </p>
      {problem ? (
        <p role="alert" className="app-error">
          {problem}
        </p>
      ) : null}
      {projects.length === 0 ? (
        <p className="app-muted">
          You are not a member of any project yet, so there is nothing to share.
        </p>
      ) : (
        <form
          onSubmit={onApprove}
          noValidate
          aria-label="Approve this app"
          className="app-device-form"
        >
          <label htmlFor="consent-project">
            Project it can use
            <select
              id="consent-project"
              className="app-select"
              value={choice}
              disabled={busy}
              onChange={(e) => {
                setChoice(e.target.value);
                setScopes((s) => s.filter((x) => x === "graph:read"));
              }}
            >
              {projects.map((p) => (
                <option key={p.id} value={p.id}>
                  {p.title} ({ROLE_LABEL[p.role]})
                </option>
              ))}
            </select>
          </label>
          <fieldset className="app-token-scopes">
            <legend>It will be able to</legend>
            {offered.map((s) => (
              <label key={s.scope} className="app-check">
                <input
                  type="checkbox"
                  checked={scopes.includes(s.scope)}
                  disabled={busy || s.scope === "graph:read"}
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
            {picked?.role === "viewer" ? (
              <p className="note">As a viewer in this project you get read-only access.</p>
            ) : null}
            <p className="note">
              It acts as you, in this project only, for 90 days. Revoke it any time in Agent tokens.
            </p>
          </fieldset>
          <div className="app-dialog-actions">
            <button type="submit" disabled={busy}>
              {busy ? "Working…" : "Approve"}
            </button>
            <button
              type="button"
              className="app-button"
              disabled={busy}
              onClick={() => {
                void act(() => leave(true));
              }}
            >
              Deny
            </button>
          </div>
        </form>
      )}
      {projects.length === 0 ? (
        <button
          type="button"
          className="app-button"
          disabled={busy}
          onClick={() => {
            void act(() => leave(true));
          }}
        >
          Deny
        </button>
      ) : null}
    </>
  );
}
