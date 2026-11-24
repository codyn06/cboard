import { useCallback, useEffect, useState } from "react";
import type { ApiClient, OAuthConnection } from "../lib/http.js";

const TONE = { active: "green", expired: "amber", revoked: "red" } as const;
const day = (iso: string) => new Date(iso).toLocaleDateString();

/**
 * Apps connected through OAuth (#34), listed beside Agent tokens. Shown only when the server has
 * MCP OAuth on and the person has connections for this project. Revoking stops the app on its next request.
 */
export function OAuthConnections(props: { api: ApiClient; projectId: string; open: boolean }) {
  const { api, projectId, open } = props;
  const [items, setItems] = useState<OAuthConnection[] | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const load = useCallback(() => {
    api.oauthConnections().then(
      (all) => {
        setItems(all?.filter((c) => c.project_id === projectId) ?? null);
      },
      (e: unknown) => {
        setProblem(e instanceof Error ? e.message : String(e));
      },
    );
  }, [api, projectId]);
  useEffect(() => {
    if (open) load();
  }, [open, load]);

  if (!items?.length && !problem) return null;
  return (
    <section aria-labelledby="oauth-title">
      <h3 id="oauth-title">Connected apps</h3>
      <p className="note">Apps you approved with OAuth. They act as you, in this project only.</p>
      {problem ? (
        <p role="alert" className="app-error">
          {problem}
        </p>
      ) : null}
      <ul className="app-member-list">
        {items?.map((c) => (
          <li key={c.id}>
            <span className="app-member-who">
              {c.client_name}
              <span className="app-muted app-token-meta">
                {" "}
                {c.scopes.join(", ")} ·{" "}
                {c.status === "active"
                  ? `expires ${day(c.expires_at)}`
                  : c.status === "expired"
                    ? `expired ${day(c.expires_at)}`
                    : `revoked ${day(c.revoked_at ?? c.expires_at)}`}
              </span>
            </span>
            <span className="app-pill" data-tone={TONE[c.status]}>
              {c.status}
            </span>
            {c.status === "active" ? (
              <button
                type="button"
                className="app-button app-button-s"
                disabled={busy}
                onClick={() => {
                  if (!window.confirm(`Disconnect “${c.client_name}”? It stops at once.`)) return;
                  setBusy(true);
                  setProblem(null);
                  api
                    .revokeOAuthConnection(c.id)
                    .catch((e: unknown) => {
                      setProblem(e instanceof Error ? e.message : String(e));
                    })
                    .finally(() => {
                      setBusy(false);
                      load();
                    });
                }}
              >
                Revoke
              </button>
            ) : null}
          </li>
        ))}
      </ul>
    </section>
  );
}
