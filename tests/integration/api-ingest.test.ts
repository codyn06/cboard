import { CSRF_HEADER, createIngestHandlers } from "@cboard/api";
import { newId } from "@cboard/contracts";
import { createHash } from "node:crypto";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { startApi, type RunningApi } from "./api-helpers.js";
import { ScriptedSubmitter, closeRig, ledger, makeRig, type Rig } from "./ingest-helpers.js";

let rig: Rig;
let api: RunningApi;
let flaky: ScriptedSubmitter;
let flakyApi: RunningApi;
beforeAll(async () => {
  rig = await makeRig();
  api = await startApi(rig.w, { ingest: createIngestHandlers(rig.service()) });
  flaky = new ScriptedSubmitter(rig.ops, (call) => (call === 1 ? "throw" : "real"));
  flakyApi = await startApi(rig.w, {
    ingest: createIngestHandlers(rig.service({ submitter: flaky })),
  });
});
afterAll(async () => {
  await api.close();
  await flakyApi.close();
  await closeRig(rig);
});

const sha = (v: string | Buffer) => createHash("sha256").update(v).digest("hex");
const path = (route: string) => `/v1/workspaces/${rig.w.workspace}/ingest/${route}`;

function ids() {
  return {
    client_request_id: `client-${newId()}`,
    operation_id: newId(),
    source_id: newId(),
    snapshot_id: newId(),
  };
}

describe("API_ingest_adapter", () => {
  it("pasted text is ingested with client ids; a retry is the same request and the same outcome", async () => {
    const login = api.login(rig.w.human.id);
    const body = { ...ids(), text: "Adapter pasted text, first.", media_type: "text/plain" };
    const first = await api.request("POST", path("paste"), { login, body });
    expect(first.status).toBe(200);
    const incorporated = first.json as { status: string; receipt: { operation_id: string } };
    expect(incorporated.status).toBe("incorporated");
    expect(incorporated.receipt.operation_id).toBe(body.operation_id);
    const again = await api.request("POST", path("paste"), { login, body });
    expect(again.status).toBe(200);
    expect(again.json).toEqual(first.json);
    const row = await ledger(rig.w, body.client_request_id);
    expect(row?.state).toBe("committed");
    expect((row?.frozen_envelope as { idempotency_key: string }).idempotency_key).toBe(
      body.client_request_id,
    );
  });

  it("the same client request id with different content is refused, never silently reused", async () => {
    const login = api.login(rig.w.human.id);
    const body = { ...ids(), text: "Reused key, original." };
    expect((await api.request("POST", path("paste"), { login, body })).status).toBe(200);
    const reused = await api.request("POST", path("paste"), {
      login,
      body: { ...body, text: "Reused key, different." },
    });
    expect(reused.status).toBe(409);
    expect(reused.json).toMatchObject({ status: "rejected", code: "IDEMPOTENCY_KEY_REUSED" });
  });

  it("a transport failure is retryable 503 and the retry keeps every id and the key", async () => {
    const login = flakyApi.login(rig.w.human.id);
    const body = { ...ids(), text: "Retry keeps identifiers." };
    const first = await flakyApi.request("POST", path("paste"), { login, body });
    expect(first.status).toBe(503);
    expect(first.headers.get("retry-after")).toBe("1");
    expect(first.json).toEqual({
      status: "pending_retry",
      operation_id: body.operation_id,
      retryable: true,
    });
    const frozen = (await ledger(rig.w, body.client_request_id))?.frozen_envelope as {
      operation_id: string;
      idempotency_key: string;
      payload: { source_id: string; snapshot_id: string };
    };
    const second = await flakyApi.request("POST", path("paste"), { login, body });
    expect(second.status).toBe(200);
    expect(frozen).toMatchObject({
      operation_id: body.operation_id,
      idempotency_key: body.client_request_id,
      payload: { source_id: body.source_id, snapshot_id: body.snapshot_id },
    });
    const reported = second.json as { receipt: { results: { id: string }[] } };
    expect(reported.receipt.results.map((r) => r.id)).toContain(body.source_id);
  });

  it("missing or malformed identifiers and unknown fields are rejected before any ledger row", async () => {
    const login = api.login(rig.w.human.id);
    const good = { ...ids(), text: "Malformed request text." };
    const cases: unknown[] = [
      { ...good, client_request_id: undefined },
      { ...good, client_request_id: "" },
      { ...good, client_request_id: "k".repeat(256) },
      { ...good, operation_id: "not-a-uuid" },
      { ...good, source_id: 7 },
      { ...good, expected_source_revision: 0 },
      { ...good, rights: 5 },
      { ...good, extra: true },
      { ...good, text: 5 },
    ];
    for (const body of cases) {
      const result = await api.request("POST", path("paste"), { login, body });
      expect(result.status).toBe(400);
      expect(result.json).toMatchObject({ status: "rejected", code: "INVALID_REQUEST" });
    }
    expect(await ledger(rig.w, good.client_request_id)).toBeUndefined();
  });

  it("an asserted raw_sha256 is verified against the received bytes, never trusted", async () => {
    const login = api.login(rig.w.human.id);
    const text = "Hash asserted by the caller.";
    const wrong = { ...ids(), text, raw_sha256: sha("something else") };
    const mismatch = await api.request("POST", path("paste"), { login, body: wrong });
    expect(mismatch.status).toBe(422);
    expect(mismatch.json).toMatchObject({ status: "rejected", code: "RAW_HASH_MISMATCH" });
    expect(await ledger(rig.w, wrong.client_request_id)).toBeUndefined();

    const malformed = { ...ids(), text, raw_sha256: "ABC" };
    expect((await api.request("POST", path("paste"), { login, body: malformed })).status).toBe(400);

    const right = { ...ids(), text, raw_sha256: sha(text) };
    expect((await api.request("POST", path("paste"), { login, body: right })).status).toBe(200);
    const stored = (await ledger(rig.w, right.client_request_id))?.frozen_envelope as {
      payload: { snapshot: { raw_sha256: string } };
    };
    expect(stored.payload.snapshot.raw_sha256).toBe(sha(text));
  });

  it("uploads carry metadata in headers, with the same hash verification", async () => {
    const login = api.login(rig.w.human.id);
    const html = "<h1>Uploaded</h1><p>Body of the upload.</p>";
    const meta = ids();
    const headers = {
      "content-type": "text/html",
      "x-cboard-client-request-id": meta.client_request_id,
      "x-cboard-operation-id": meta.operation_id,
      "x-cboard-source-id": meta.source_id,
      "x-cboard-snapshot-id": meta.snapshot_id,
      "x-cboard-filename": encodeURIComponent("my page.html"),
    };
    const bad = await api.request("POST", path("upload"), {
      login,
      rawBody: html,
      headers: { ...headers, "x-cboard-raw-sha256": sha("nope") },
    });
    expect(bad.status).toBe(422);
    expect(bad.json).toMatchObject({ code: "RAW_HASH_MISMATCH" });
    const ok = await api.request("POST", path("upload"), {
      login,
      rawBody: html,
      headers: { ...headers, "x-cboard-raw-sha256": sha(html) },
    });
    expect(ok.status).toBe(200);
    expect(ok.json).toMatchObject({ status: "incorporated" });
  });

  it("JSON routes refuse form-style content types", async () => {
    const login = api.login(rig.w.human.id);
    const body = JSON.stringify({ ...ids(), text: "Not json typed." });
    const result = await api.request("POST", path("paste"), {
      login,
      rawBody: body,
      headers: { "content-type": "text/plain" },
    });
    expect(result.status).toBe(415);
  });

  it("a fetch failure is a terminal 422 that is not retryable", async () => {
    const login = api.login(rig.w.human.id);
    const body = { ...ids(), url: "http://10.0.0.1/never" };
    const result = await api.request("POST", path("url"), { login, body });
    expect(result.status).toBe(422);
    expect(result.json).toMatchObject({
      status: "failed",
      retryable: false,
      failure: { code: "FETCH_BLOCKED" },
    });
  });
});

describe("API_ingest_session_protections", () => {
  const body = () => ({ ...ids(), text: "Protected route text." });

  it("refuses requests without a session, CSRF token, or same-origin proof, before any ledger row", async () => {
    const login = api.login(rig.w.human.id);
    const payload = body();
    const anonymous = await api.request("POST", path("paste"), { body: payload });
    expect(anonymous.status).toBe(401);
    const noCsrf = await api.request("POST", path("paste"), {
      login,
      body: payload,
      headers: { [CSRF_HEADER]: undefined },
    });
    expect(noCsrf.status).toBe(403);
    const crossOrigin = await api.request("POST", path("paste"), {
      login,
      body: payload,
      headers: { origin: "https://evil.example" },
    });
    expect(crossOrigin.status).toBe(403);
    const crossSite = await api.request("POST", path("paste"), {
      login,
      body: payload,
      headers: { origin: undefined, "sec-fetch-site": "cross-site" },
    });
    expect(crossSite.status).toBe(403);
    expect(await ledger(rig.w, payload.client_request_id)).toBeUndefined();
  });

  it("a former member gets 403 and no replay of an earlier outcome", async () => {
    const user = await rig.w.newHuman();
    const login = api.login(user.id);
    const payload = body();
    const first = await api.request("POST", path("paste"), { login, body: payload });
    expect(first.status).toBe(200);
    await rig.w.removeMember(user);
    const after = await api.request("POST", path("paste"), { login, body: payload });
    expect(after.status).toBe(403);
    expect(after.text).not.toContain("commit_id");
  });

  it("membership lost during submission is a terminal 403 not_submitted, not a retryable 503", async () => {
    const user = await rig.w.newHuman();
    const losing = await startApi(rig.w, {
      ingest: createIngestHandlers(
        rig.service({
          submitter: {
            submitIngestedAsHuman: async (raw, session) => {
              await rig.w.removeMember(user);
              return rig.ops.submitIngestedAsHuman(raw, session);
            },
          },
        }),
      ),
    });
    try {
      const result = await losing.request("POST", path("paste"), {
        login: losing.login(user.id),
        body: body(),
      });
      expect(result.status).toBe(403);
      expect(result.json).toEqual({
        status: "not_submitted",
        code: "MEMBERSHIP_LOST",
        retryable: false,
      });
    } finally {
      await losing.close();
    }
  });
});
