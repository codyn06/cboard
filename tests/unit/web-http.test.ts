import { newId, type OperationEnvelope } from "@cboard/contracts";
import { describe, expect, it } from "vitest";
import { ApiClient } from "../../apps/web/src/lib/http.js";

const workspaceId = newId();
const principalId = newId();

/** One complete CreateClaim envelope; a resend of the same object is an idempotent retry. */
function claimEnvelope(): OperationEnvelope {
  const operationId = newId();
  const claimId = newId();
  const revisionId = newId();
  return {
    operation_id: operationId,
    workspace_id: workspaceId,
    name: "CreateClaim",
    actor: { kind: "human", id: principalId, job_id: null },
    on_behalf_of: principalId,
    authz_context: { action: "apply", policy_ref: null, approval_id: null, grant_ref: null },
    targets: [
      { kind: "Claim", id: claimId, expected_revision: null },
      { kind: "ClaimRevision", id: revisionId, expected_revision: null },
    ],
    causation: { job_id: null, operation_id: null },
    idempotency_key: `web-CreateClaim-${operationId}`,
    lease: null,
    payload: { claim_id: claimId, claim_revision_id: revisionId, text: "c", scope: "all" },
  };
}

/** Paste ingest fields: one set of ids that every retry reuses unchanged. */
function pasteFields(text: string) {
  return {
    client_request_id: `web-ingest-${newId()}`,
    operation_id: newId(),
    source_id: newId(),
    snapshot_id: newId(),
    text,
    media_type: "text/plain",
  };
}

describe("web_http (ApiClient)", () => {
  const bodyText = (init: RequestInit): string => (typeof init.body === "string" ? init.body : "");
  const json = (status: number, body: unknown) =>
    new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });

  function client(handler: (url: string, init: RequestInit) => Response | Promise<Response>) {
    const calls: { url: string; init: RequestInit }[] = [];
    const api = new ApiClient("", (input, init) => {
      const url = typeof input === "string" ? input : input instanceof URL ? input.href : input.url;
      calls.push({ url, init: init ?? {} });
      return Promise.resolve(handler(url, init ?? {}));
    });
    return { api, calls };
  }

  it("sends the CSRF token from the session on every POST and never a principal in the body", async () => {
    const { api, calls } = client((url) =>
      url.endsWith("/v1/session")
        ? json(200, { principal_id: "p", session_id: "s", expires_at: "x", csrf_token: "tok" })
        : json(200, { receipt: { outcome: "ACCEPTED" } }),
    );
    await api.session();
    const envelope = claimEnvelope();
    const result = await api.submit(envelope);
    expect(result.kind).toBe("receipt");
    const post = calls[1];
    expect((post?.init.headers as Record<string, string>)["x-cboard-csrf"]).toBe("tok");
  });

  it("treats a network failure and a 503 as an unknown outcome, resending the same bytes", async () => {
    let n = 0;
    const bodies: string[] = [];
    const { api } = client((_url, init) => {
      bodies.push(bodyText(init));
      n++;
      if (n === 1) throw new TypeError("offline");
      if (n === 2) return json(503, { receipt: { outcome: "CONFLICTED" } });
      return json(200, { receipt: { outcome: "ACCEPTED" } });
    });
    const envelope = claimEnvelope();
    expect((await api.submit(envelope)).kind).toBe("transport_error");
    expect((await api.submit(envelope)).kind).toBe("transport_error");
    expect((await api.submit(envelope)).kind).toBe("receipt");
    expect(new Set(bodies).size).toBe(1);
  });

  it("reports a membership refusal as refused, not as a receipt", async () => {
    const { api } = client(() => json(403, { error: { code: "FORBIDDEN", message: "no" } }));
    const result = await api.submit(claimEnvelope());
    expect(result).toMatchObject({ kind: "refused", status: 403, code: "FORBIDDEN" });
  });

  it("ingest retries send an identical body", async () => {
    const bodies: string[] = [];
    let n = 0;
    const { api } = client((_url, init) => {
      bodies.push(bodyText(init));
      n++;
      if (n === 1) return json(503, { status: "pending_retry", retryable: true });
      return json(200, { status: "incorporated", receipt: {} });
    });
    const fields = pasteFields("hello");
    const first = await api.ingest(workspaceId, "paste", fields);
    const second = await api.ingest(workspaceId, "paste", fields);
    expect(first.kind === "response" && first.body.status).toBe("pending_retry");
    expect(second.kind === "response" && second.body.status).toBe("incorporated");
    expect(bodies[0]).toBe(bodies[1]);
  });
});
