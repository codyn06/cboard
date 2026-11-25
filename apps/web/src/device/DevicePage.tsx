import { useEffect, useMemo, useState, type SyntheticEvent } from "react";
import {
  ApiClient,
  type AuthConfig,
  type DeviceLookup,
  type DeviceProject,
  type ProjectVisibility,
  type TokenScope,
} from "../lib/http.js";
import { SignIn } from "../shell/SignIn.js";
import {
  approveFailure,
  forgetCode,
  lookupFailure,
  lookupProblem,
  normalizeCode,
  rememberCode,
  SCOPE_LABEL,
  scopesForRole,
} from "./code.js";
import "../shell/tokens.css";
import "../shell/shell.css";
import "./device.css";

const NEW = "__new__";
const LIFETIMES = [7, 30, 90] as const;
const ROLE_LABEL = { owner: "Owner", admin: "Admin", editor: "Editor", viewer: "Viewer" } as const;

type Auth = { state: "loading" } | { state: "out"; config: AuthConfig | null } | { state: "in" };
type Done = { project: string; days: number } | "denied";

/**
 * /device: where `cboard login` sends a person (#132). Sign in if needed, confirm the code matches
 * the terminal, choose a project, and approve or deny. The terminal receives the token itself.
 */
export function DevicePage() {
  const api = useMemo(() => new ApiClient(), []);
  const [auth, setAuth] = useState<Auth>({ state: "loading" });
  const [code, setCode] = useState<string | null>(() =>
    normalizeCode(new URLSearchParams(window.location.search).get("code")),
  );
  const [fatal, setFatal] = useState<string | null>(null);

  useEffect(() => {
    // Keep the code across a sign-in redirect; it is not a credential on its own.
    if (code) rememberCode(code);
  }, [code]);

  useEffect(() => {
    void (async () => {
      try {
        if (await api.session()) setAuth({ state: "in" });
        else setAuth({ state: "out", config: await api.authConfig() });
      } catch (e) {
        setFatal(e instanceof Error ? e.message : String(e));
      }
    })();
  }, [api]);

  // Signing in can finish in another tab (emailed link, provider redirect); the session cookie is
  // shared, so pick it up when this tab regains focus and the pending code is still here (#155).
  const signedOut = auth.state === "out";
  useEffect(() => {
    if (!signedOut) return;
    const recheck = () => {
      if (document.visibilityState === "hidden") return;
      void api
        .session()
        .then((s) => {
          if (s) setAuth({ state: "in" });
        })
        .catch(() => undefined);
    };
    document.addEventListener("visibilitychange", recheck);
    window.addEventListener("focus", recheck);
    return () => {
      document.removeEventListener("visibilitychange", recheck);
      window.removeEventListener("focus", recheck);
    };
  }, [api, signedOut]);

  // The exchange already stored the CSRF token on the client.
  const onSession = () => {
    setAuth({ state: "in" });
  };

  return (
    <main className="app-empty app-device">
      <h1>Connect your terminal</h1>
      {fatal ? (
        <p role="alert" className="app-error">
          {fatal}
        </p>
      ) : auth.state === "loading" ? (
        <p className="app-muted" role="status">
          One moment.
        </p>
      ) : auth.state === "out" ? (
        <>
          {code ? <CodeBadge code={code} /> : null}
          <p className="note">
            Sign in to approve this request. If sign-in opens in another tab, come back here when
            you are done; this page keeps your code.
          </p>
          <SignIn api={api} config={auth.config} onSession={onSession} />
        </>
      ) : (
        <Approve api={api} code={code} setCode={setCode} />
      )}
    </main>
  );
}

function CodeBadge({ code }: { code: string }) {
  return (
    <div className="app-device-code">
      <p className="note" id="device-code-label">
        Confirm this matches your terminal
      </p>
      <p className="app-device-code-value" aria-labelledby="device-code-label">
        {code}
      </p>
    </div>
  );
}

function Approve(props: {
  api: ApiClient;
  code: string | null;
  setCode: (code: string | null) => void;
}) {
  const { api, code } = props;
  const [typed, setTyped] = useState("");
  const [typedProblem, setTypedProblem] = useState<string | null>(null);
  const [lookup, setLookup] = useState<DeviceLookup | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const [projects, setProjects] = useState<DeviceProject[] | null>(null);
  const [choice, setChoice] = useState<string>("");
  const [title, setTitle] = useState("");
  const [visibility, setVisibility] = useState<ProjectVisibility>("private");
  const [days, setDays] = useState<number>(30);
  const [scopes, setScopes] = useState<TokenScope[] | null>(null);
  const [busy, setBusy] = useState(false);
  const [done, setDone] = useState<Done | null>(null);

  useEffect(() => {
    if (!code) return;
    setLookup(null);
    setProblem(null);
    setDone(null);
    void (async () => {
      try {
        const [found, mine] = await Promise.all([api.deviceLookup(code), api.deviceProjects()]);
        setProjects(mine);
        setChoice((current) => current || mine[0]?.id || NEW);
        setLookup(found);
        const stop = lookupProblem(found);
        setProblem(stop);
        // Keep the pending code only as long as the server says it can be approved.
        if (stop) forgetCode();
        else rememberCode(code, found.expires_at);
      } catch (e) {
        setProblem(lookupFailure(e));
      }
    })();
  }, [api, code]);

  const onType = (e: SyntheticEvent) => {
    e.preventDefault();
    const next = normalizeCode(typed);
    if (!next) {
      setTypedProblem("Enter the 8-character code from your terminal, like ABCD-EFGH.");
      return;
    }
    setTypedProblem(null);
    props.setCode(next);
    window.history.replaceState(null, "", `/device?code=${next}`);
  };

  if (!code) {
    return (
      <form onSubmit={onType} noValidate aria-label="Enter your code" className="app-device-form">
        <label htmlFor="device-code-input">
          Code from your terminal
          <input
            id="device-code-input"
            autoComplete="off"
            autoCapitalize="characters"
            spellCheck={false}
            placeholder="ABCD-EFGH"
            maxLength={9}
            value={typed}
            aria-invalid={typedProblem ? true : undefined}
            aria-describedby={typedProblem ? "device-code-problem" : undefined}
            onChange={(e) => {
              setTyped(e.target.value);
            }}
          />
        </label>
        {typedProblem ? (
          <p id="device-code-problem" role="alert" className="app-error">
            {typedProblem}
          </p>
        ) : null}
        <button type="submit">Continue</button>
      </form>
    );
  }

  if (done === "denied") {
    return (
      <>
        <p role="status" className="app-device-result">
          Request denied. Nothing was shared with your terminal.
        </p>
        <p className="note">You can close this tab.</p>
      </>
    );
  }
  if (done) {
    return (
      <>
        <p role="status" className="app-device-result">
          Approved. You can close this tab; your terminal continues.
        </p>
        <p className="note">
          Access to “{done.project}” expires in {done.days} days. Revoke it any time in Agent
          tokens.
        </p>
      </>
    );
  }

  const creating = choice === NEW;
  const picked = projects?.find((p) => p.id === choice) ?? null;
  const role = picked?.role ?? "owner";
  const offered = scopesForRole(role);
  // Until the person edits the boxes, the selection is every scope the role allows.
  const chosen = (scopes ?? offered).filter((s) => offered.includes(s));
  const ready = lookup?.status === "pending" && projects !== null && !problem;

  const act = async (work: () => Promise<void>) => {
    if (busy) return;
    setBusy(true);
    setProblem(null);
    try {
      await work();
    } catch (e) {
      setProblem(approveFailure(e));
    } finally {
      setBusy(false);
    }
  };

  const onApprove = (e: SyntheticEvent) => {
    e.preventDefault();
    if (creating && !title.trim()) {
      setProblem("Enter a name for the new project.");
      return;
    }
    if (!chosen.length) {
      setProblem("Choose at least one scope.");
      return;
    }
    void act(async () => {
      let projectId = choice;
      let name = picked?.title ?? "";
      if (creating) {
        const made = await api.createDeviceProject({ title: title.trim(), visibility });
        projectId = made.id;
        name = made.title;
      }
      await api.deviceApprove({ user_code: code, project_id: projectId, days, scopes: chosen });
      forgetCode();
      setDone({ project: name, days });
    });
  };

  const onDeny = () => {
    void act(async () => {
      await api.deviceDeny(code);
      forgetCode();
      setDone("denied");
    });
  };

  return (
    <>
      <CodeBadge code={code} />
      {problem ? (
        <p role="alert" className="app-error">
          {problem}
        </p>
      ) : null}
      {!lookup && !problem ? (
        <p className="app-muted" role="status">
          Checking the code…
        </p>
      ) : null}
      {lookup && !ready ? (
        <a className="app-button" href="/device">
          Enter a different code
        </a>
      ) : null}
      {ready ? (
        <form
          onSubmit={onApprove}
          noValidate
          aria-label="Approve this terminal"
          className="app-device-form"
        >
          <label htmlFor="device-project">
            Project
            <select
              id="device-project"
              className="app-select"
              value={choice}
              disabled={busy}
              onChange={(e) => {
                setChoice(e.target.value);
                setScopes(null); // back to the new role's defaults
              }}
            >
              {projects.map((p) => (
                <option key={p.id} value={p.id}>
                  {p.title} ({ROLE_LABEL[p.role]})
                </option>
              ))}
              <option value={NEW}>Create a new project…</option>
            </select>
          </label>
          {creating ? (
            <fieldset className="app-token-scopes">
              <legend>New project</legend>
              <label htmlFor="device-new-title">
                Project name
                <input
                  id="device-new-title"
                  autoComplete="off"
                  maxLength={200}
                  disabled={busy}
                  value={title}
                  onChange={(e) => {
                    setTitle(e.target.value);
                  }}
                />
              </label>
              <label className="app-check">
                <input
                  type="checkbox"
                  checked={visibility === "public"}
                  disabled={busy}
                  onChange={(e) => {
                    setVisibility(e.target.checked ? "public" : "private");
                  }}
                />
                <span>
                  Make it public <span className="app-muted">(private unless checked)</span>
                </span>
              </label>
            </fieldset>
          ) : null}
          <fieldset className="app-token-scopes">
            <legend>This terminal will be able to</legend>
            {offered.map((s) => (
              <label key={s} className="app-check">
                <input
                  type="checkbox"
                  checked={chosen.includes(s)}
                  disabled={busy}
                  onChange={(e) => {
                    const on = e.target.checked;
                    setScopes(offered.filter((x) => (x === s ? on : chosen.includes(x))));
                  }}
                />
                <span>
                  {SCOPE_LABEL[s]} <code className="app-muted">{s}</code>
                </span>
              </label>
            ))}
            {role === "viewer" ? (
              <p className="note">As a viewer in this project you get read-only access.</p>
            ) : null}
          </fieldset>
          <label htmlFor="device-days">
            Access expires after
            <select
              id="device-days"
              className="app-select"
              value={days}
              disabled={busy}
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
          <div className="app-dialog-actions">
            <button type="submit" disabled={busy}>
              {busy ? "Working…" : "Approve"}
            </button>
            <button type="button" className="app-button" disabled={busy} onClick={onDeny}>
              Deny
            </button>
          </div>
        </form>
      ) : null}
    </>
  );
}
