import { useCallback, useEffect, useMemo, useState } from "react";
import { BoardPanel } from "../board/BoardPanel.js";
import { ApiClient, type Session } from "../lib/http.js";
import { loadWorkspace, type WorkspaceData } from "../lib/load.js";
import { ClaimsPanel } from "./ClaimsPanel.js";
import { Login } from "./Login.js";
import { SnapshotPanel } from "./SnapshotPanel.js";
import { SourcesPanel } from "./SourcesPanel.js";

type Phase = "starting" | "signed_out" | "signed_in";

const message = (e: unknown): string => (e instanceof Error ? e.message : String(e));

function WorkspaceView(props: { api: ApiClient; session: Session; workspace: string }) {
  const { api, session, workspace } = props;
  const who = useMemo(
    () => ({ workspaceId: workspace, principalId: session.principal_id }),
    [workspace, session.principal_id],
  );
  const [data, setData] = useState<WorkspaceData | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [snapshotId, setSnapshotId] = useState<string | null>(null);

  const reload = useCallback(() => {
    loadWorkspace(api, workspace).then(
      (next) => {
        setData(next);
        setError(null);
      },
      (e: unknown) => {
        setError(message(e));
      },
    );
  }, [api, workspace]);

  useEffect(() => {
    setData(null);
    setSnapshotId(null);
    reload();
  }, [reload]);

  if (error) return <p className="problem">{error}</p>;
  if (!data) return <p>Loading workspace</p>;
  return (
    <>
      <SourcesPanel
        api={api}
        workspace={workspace}
        data={data}
        onIncorporated={(id) => {
          setSnapshotId(id);
          reload();
        }}
        onSelectSnapshot={setSnapshotId}
      />
      <SnapshotPanel api={api} who={who} data={data} snapshotId={snapshotId} onChanged={reload} />
      <ClaimsPanel api={api} who={who} data={data} onChanged={reload} />
      <BoardPanel api={api} who={who} />
    </>
  );
}

export function App() {
  const api = useMemo(() => new ApiClient(), []);
  const [phase, setPhase] = useState<Phase>("starting");
  const [session, setSession] = useState<Session | null>(null);
  const [workspaces, setWorkspaces] = useState<string[]>([]);
  const [workspace, setWorkspace] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const enter = useCallback(
    async (next: Session) => {
      setSession(next);
      try {
        const ids = await api.workspaces();
        setWorkspaces(ids);
        setWorkspace(ids[0] ?? null);
        setPhase("signed_in");
      } catch (e) {
        setError(message(e));
      }
    },
    [api],
  );

  useEffect(() => {
    api.session().then(
      (existing) => {
        if (existing) void enter(existing);
        else setPhase("signed_out");
      },
      (e: unknown) => {
        setError(message(e));
        setPhase("signed_out");
      },
    );
  }, [api, enter]);

  return (
    <main>
      <h1>cboard research workspace</h1>
      {error ? <p className="problem">{error}</p> : null}
      {phase === "starting" ? <p>Checking session</p> : null}
      {phase === "signed_out" ? <Login api={api} onSession={(s) => void enter(s)} /> : null}
      {phase === "signed_in" && session ? (
        <>
          <p data-testid="whoami">
            Signed in as <code>{session.principal_id}</code>{" "}
            <button
              type="button"
              onClick={() => {
                void api.logout().then(() => {
                  setSession(null);
                  setWorkspace(null);
                  setPhase("signed_out");
                });
              }}
            >
              Sign out
            </button>
          </p>
          {workspaces.length === 0 ? (
            <p data-testid="no-workspaces">You are not a member of any workspace.</p>
          ) : (
            <label>
              Workspace{" "}
              <select
                data-testid="workspace-select"
                value={workspace ?? ""}
                onChange={(e) => {
                  setWorkspace(e.target.value);
                }}
              >
                {workspaces.map((id) => (
                  <option key={id} value={id}>
                    {id}
                  </option>
                ))}
              </select>
            </label>
          )}
          {workspace ? <WorkspaceView api={api} session={session} workspace={workspace} /> : null}
        </>
      ) : null}
    </main>
  );
}
