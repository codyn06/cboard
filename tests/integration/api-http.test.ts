import { CedarAuthorizationEvaluator } from "@cboard/authorization";
import {
  createApiServer,
  mintSession,
  receiptStatus,
  serializeSessionCookie,
  sessionKeyFrom,
} from "@cboard/api";
import {
  BATCH_MAX_ENTRIES,
  newId,
  type BatchEntryResult,
  type HumanSession,
  type Receipt,
  type Uuid,
} from "@cboard/contracts";
import { OperationService, chunkDigest } from "@cboard/operation-service";
import { request as httpRequest } from "node:http";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { startApi, type RunningApi } from "./api-helpers.js";
import { World, creating, mutating } from "./harness.js";

let w: World;
let other: World;
let api: RunningApi;
beforeAll(async () => {
  w = await World.create();
  other = await World.create();
  api = await startApi(w);
});
afterAll(async () => {
  await api.close();
  await w.close();
  await other.close();
});

const board = (options: Parameters<World["envelope"]>[2] = {}) => {
  const boardId = newId();
  return {
    boardId,
    envelope: w.envelope(
      "CreateBoard",
      { board_id: boardId, title: "b" },
      { targets: [creating(boardId, "Board")], ...options },
    ),
  };
};
const operationsNamed = (key: string) =>
  w.count(`SELECT count(*) AS n FROM operations WHERE idempotency_key = $1`, [key]);
const boardsIn = (workspace: Uuid) =>
  w.count(`SELECT count(*) AS n FROM board_heads WHERE workspace_id = $1`, [workspace]);

describe("authentication", () => {
  it("API_unauthenticated_requests_are_401", async () => {
    const { envelope } = board();
    expect((await api.request("POST", "/v1/operations", { body: envelope })).status).toBe(401);
    expect((await api.request("GET", `/v1/workspaces/${w.workspace}/boards`)).status).toBe(401);
    expect((await api.request("GET", "/v1/session")).status).toBe(401);
    expect(await operationsNamed(envelope.idempotency_key)).toBe(0);
  });

  it("API_tampered_and_expired_cookies_are_401", async () => {
    const good = api.login(w.human.id);
    expect((await api.request("GET", "/v1/session", { login: good })).status).toBe(200);

    const [version, payload, mac] = good.cookieValue.split(".") as [string, string, string];
    const claims = JSON.parse(Buffer.from(payload, "base64url").toString()) as Record<
      string,
      unknown
    >;
    const forgedPayload = Buffer.from(
      JSON.stringify({ ...claims, principal_id: other.human.id }),
    ).toString("base64url");
    const flipped = mac.slice(0, -2) + (mac.endsWith("A") ? "BB" : "AA");
    const bad = [
      `${version}.${forgedPayload}.${mac}`,
      `${version}.${payload}.${flipped}`,
      `${version}.${payload}`,
      "garbage",
      `v2.${payload}.${mac}`,
    ];
    for (const value of bad) {
      const login = { ...good, cookie: `cboard_session=${value}` };
      expect((await api.request("GET", "/v1/session", { login })).status).toBe(401);
    }
    // Signed by a different key.
    const foreign = serializeSessionCookie(
      mintSession(sessionKeyFrom("x".repeat(40)), w.human.id),
      {
        secure: false,
      },
    ).split(";")[0] as string;
    expect(
      (await api.request("GET", "/v1/session", { login: { ...good, cookie: foreign } })).status,
    ).toBe(401);

    const expired = api.login(w.human.id, {
      now: new Date(Date.now() - 3 * 3600_000),
      ttlSeconds: 3600,
    });
    expect((await api.request("GET", "/v1/session", { login: expired })).status).toBe(401);
  });

  it("API_session_cookie_is_not_echoed_in_errors", async () => {
    const good = api.login(w.human.id);
    const res = await api.request("POST", "/v1/operations", { login: good, rawBody: "{not json" });
    expect(res.status).toBe(400);
    expect(res.text).not.toContain(good.cookieValue);
  });

  it("API_non_member_is_403_on_reads_writes_and_batches", async () => {
    const outsider = await other.newHuman();
    const login = api.login(outsider.id);
    const { envelope, boardId } = board();
    const mine = {
      ...envelope,
      actor: { ...envelope.actor, id: outsider.id },
      on_behalf_of: outsider.id,
    };
    const key = envelope.idempotency_key;
    expect((await api.request("POST", "/v1/operations", { login, body: mine })).status).toBe(403);
    expect(
      (await api.request("POST", "/v1/operations/batch", { login, body: { operations: [mine] } }))
        .status,
    ).toBe(403);
    expect(
      (await api.request("GET", `/v1/workspaces/${w.workspace}/boards`, { login })).status,
    ).toBe(403);
    expect(await operationsNamed(key)).toBe(0);
    expect(await w.count(`SELECT count(*) AS n FROM board_heads WHERE id = $1`, [boardId])).toBe(0);

    // A removed member loses access on the very next request (checked against the database).
    const temp = await w.newHuman();
    const tempLogin = api.login(temp.id);
    const path = `/v1/workspaces/${w.workspace}/boards`;
    expect((await api.request("GET", path, { login: tempLogin })).status).toBe(200);
    await w.removeMember(temp);
    expect((await api.request("GET", path, { login: tempLogin })).status).toBe(403);
  });
});

describe("cross-site protection", () => {
  it("API_cross_site_post_rejected_without_side_effects", async () => {
    const login = api.login(w.human.id);
    const { envelope } = board();
    const attempts: Record<string, string | undefined>[] = [
      { origin: "https://evil.example" },
      { origin: "null" },
      { origin: undefined },
      { origin: undefined, "sec-fetch-site": "same-site" },
      { "sec-fetch-site": "cross-site" },
    ];
    for (const headers of attempts) {
      const res = await api.request("POST", "/v1/operations", { login, body: envelope, headers });
      expect(res.status).toBe(403);
      expect(res.json).toMatchObject({ error: { code: "CROSS_SITE_REJECTED" } });
    }
    expect(await operationsNamed(envelope.idempotency_key)).toBe(0);
    // Without Origin, Sec-Fetch-Site: same-origin is accepted.
    const ok = await api.request("POST", "/v1/operations", {
      login,
      body: envelope,
      headers: { origin: undefined, "sec-fetch-site": "same-origin" },
    });
    expect(ok.status).toBe(200);
    // Cross-site reads are refused too.
    const read = await api.request("GET", "/v1/session", {
      login,
      headers: { "sec-fetch-site": "cross-site" },
    });
    expect(read.status).toBe(403);
  });

  it("API_csrf_header_and_json_content_type_required", async () => {
    const login = api.login(w.human.id);
    const { envelope } = board();
    const missing = await api.request("POST", "/v1/operations", {
      login,
      body: envelope,
      headers: { "x-cboard-csrf": undefined },
    });
    expect(missing.status).toBe(403);
    expect(missing.json).toMatchObject({ error: { code: "CSRF_REJECTED" } });
    const wrong = await api.request("POST", "/v1/operations", {
      login,
      body: envelope,
      headers: { "x-cboard-csrf": `${login.csrf.slice(1)}x` },
    });
    expect(wrong.status).toBe(403);
    // A CSRF token bound to another session is useless.
    const stolen = api.login(w.human.id);
    const mixed = await api.request("POST", "/v1/operations", {
      login,
      body: envelope,
      headers: { "x-cboard-csrf": stolen.csrf },
    });
    expect(mixed.status).toBe(403);
    const form = await api.request("POST", "/v1/operations", {
      login,
      rawBody: JSON.stringify(envelope),
      headers: { "content-type": "text/plain" },
    });
    expect(form.status).toBe(415);
    expect(await operationsNamed(envelope.idempotency_key)).toBe(0);
  });

  it("API_dev_mint_is_gated_and_sets_protective_cookie_attributes", async () => {
    const token = "m".repeat(24);
    const minting = await startApi(w, { devMintToken: token });
    try {
      const body = { principal_id: w.human.id };
      const headers = { "x-cboard-dev-mint-token": token };
      expect((await minting.request("POST", "/v1/dev/session", { body })).status).toBe(401);
      const unknown = await minting.request("POST", "/v1/dev/session", {
        body: { principal_id: newId() },
        headers,
      });
      expect(unknown.status).toBe(403);
      const cross = await minting.request("POST", "/v1/dev/session", {
        body,
        headers: { ...headers, origin: "https://evil.example" },
      });
      expect(cross.status).toBe(403);
      const ok = await minting.request("POST", "/v1/dev/session", { body, headers });
      expect(ok.status).toBe(201);
      const cookie = ok.headers.get("set-cookie") ?? "";
      expect(cookie).toMatch(/^cboard_session=v1\./);
      expect(cookie).toContain("HttpOnly");
      expect(cookie).toContain("SameSite=Strict");
      expect(cookie).toContain("Path=/");
      expect(cookie).toMatch(/Max-Age=\d+/);
      expect(cookie).not.toContain("Secure");
      const cookieValue = cookie.split(";")[0]?.split("=")[1] ?? "";
      expect(ok.text).not.toContain(cookieValue);
      // The minted cookie works with the returned CSRF token.
      const csrf = (ok.json as { csrf_token: string }).csrf_token;
      const used = await minting.request("POST", "/v1/operations", {
        login: { cookie: `cboard_session=${cookieValue}`, cookieValue, csrf },
        body: board().envelope,
      });
      expect(used.status).toBe(200);
      // Disabled by default.
      const off = await api.request("POST", "/v1/dev/session", { body, headers });
      expect(off.status).toBe(404);
    } finally {
      await minting.close();
    }
    const secure = await startApi(w, { devMintToken: token, secureCookies: true });
    try {
      const res = await secure.request("POST", "/v1/dev/session", {
        body: { principal_id: w.human.id },
        headers: { "x-cboard-dev-mint-token": token },
      });
      expect(res.headers.get("set-cookie")).toContain("Secure");
    } finally {
      await secure.close();
    }
  });
});

describe("human ingress only", () => {
  it("API_no_route_reaches_submit_raw", async () => {
    const calls = { submit: 0, human: [] as HumanSession[] };
    const spy = {
      submit: () => {
        calls.submit += 1;
        return Promise.reject(new Error("raw submit must be unreachable"));
      },
      submitAsHuman: (_raw: unknown, session: HumanSession): Promise<Receipt> => {
        calls.human.push(session);
        return Promise.resolve({
          outcome: "REJECTED",
          operation_id: newId(),
          reason_code: "ENVELOPE_INVALID",
          explanation: "spy",
        });
      },
    };
    const guarded = await startApi(w, { service: spy });
    try {
      const login = guarded.login(w.human.id);
      const { envelope } = board();
      // A client-supplied principal never changes who the session is.
      const spoof = { ...envelope, actor: { ...envelope.actor, id: other.human.id } };
      const paths = [
        "/v1/operations",
        "/v1/operations/raw",
        "/v1/operations/submit",
        "/v1/submit",
        "/v1/raw",
        "/v1/internal/submit",
        "/submit",
        `/v1/workspaces/${w.workspace}/operations`,
        `/v1/workspaces/${w.workspace}/submit`,
      ];
      for (const path of paths) {
        for (const body of [envelope, spoof, { operations: [envelope, spoof] }]) {
          await guarded.request("POST", path, { login, body });
        }
        await guarded.request("GET", path, { login });
      }
      expect(calls.submit).toBe(0);
      expect(calls.human.length).toBeGreaterThan(0);
      for (const session of calls.human) {
        expect(session).toEqual({
          kind: "human_session",
          principal_id: w.human.id,
          session_id: expect.any(String) as string,
        });
      }
    } finally {
      await guarded.close();
    }
  });

  it("API_mismatched_actor_is_UNAUTHENTICATED_and_key_not_consumed", async () => {
    const login = api.login(w.human.id);
    const { envelope } = board();
    const key = envelope.idempotency_key;
    const forged = [
      { ...envelope, actor: { ...envelope.actor, id: other.human.id } },
      { ...envelope, on_behalf_of: other.human.id },
      { ...envelope, actor: w.agent },
    ];
    for (const bad of forged) {
      const res = await api.request("POST", "/v1/operations", { login, body: bad });
      expect(res.status).toBe(401);
      expect(res.json).toMatchObject({
        receipt: { outcome: "REJECTED", reason_code: "UNAUTHENTICATED" },
      });
    }
    expect(await operationsNamed(key)).toBe(0);
    const good = await api.request("POST", "/v1/operations", { login, body: envelope });
    expect(good.status).toBe(200);
    expect(good.json).toMatchObject({ receipt: { outcome: "ACCEPTED" } });
    expect(await operationsNamed(key)).toBe(1);
  });
});

describe("receipts and batches", () => {
  it("API_receipt_fidelity_status_matches_outcome", async () => {
    const login = api.login(w.human.id);
    const { envelope, boardId } = board();
    const first = await api.request("POST", "/v1/operations", { login, body: envelope });
    expect(first.status).toBe(200);
    expect((first.json as { receipt: Receipt }).receipt.outcome).toBe("ACCEPTED");
    // Idempotent replay returns the same receipt.
    const replay = await api.request("POST", "/v1/operations", { login, body: envelope });
    expect(replay.json).toEqual(first.json);

    // Same key, different payload: a terminal rejection, never reported as success.
    const reused = await api.request("POST", "/v1/operations", {
      login,
      body: { ...envelope, payload: { board_id: boardId, title: "other" } },
    });
    expect(reused.status).toBe(409);
    expect(reused.json).toMatchObject({
      receipt: { outcome: "REJECTED", reason_code: "IDEMPOTENCY_KEY_REUSED" },
    });

    // Re-creating an existing record under a fresh key is not success.
    const dup = await api.request("POST", "/v1/operations", {
      login,
      body: w.envelope(
        "CreateBoard",
        { board_id: boardId, title: "b" },
        { targets: [creating(boardId, "Board")] },
      ),
    });
    const dupReceipt = (dup.json as { receipt: Receipt }).receipt;
    expect(dupReceipt.outcome).not.toBe("ACCEPTED");
    expect(dup.status).toBe(receiptStatus(dupReceipt));
    expect(dup.status).toBeGreaterThanOrEqual(400);

    // Invalid payload: REJECTED with 422.
    const bad = await api.request("POST", "/v1/operations", {
      login,
      body: w.envelope("CreateBoard", { nope: 1 }, { targets: [creating(newId(), "Board")] }),
    });
    expect(bad.status).toBe(422);
    expect(bad.json).toMatchObject({ receipt: { outcome: "REJECTED" } });

    // Invalid envelopes still produce a receipt, not an HTTP success.
    const garbage = await api.request("POST", "/v1/operations", {
      login,
      body: { hello: "world" },
    });
    expect(garbage.status).toBe(422);
    expect(garbage.json).toMatchObject({
      receipt: { outcome: "REJECTED", reason_code: "ENVELOPE_INVALID" },
    });
  });

  it("API_batch_limit_exceeded", async () => {
    const login = api.login(w.human.id);
    const before = await boardsIn(w.workspace);
    const operations = Array.from({ length: BATCH_MAX_ENTRIES + 1 }, () => board().envelope);
    const res = await api.request("POST", "/v1/operations/batch", { login, body: { operations } });
    expect(res.status).toBe(422);
    expect(res.json).toMatchObject({ error: { code: "BATCH_LIMIT_EXCEEDED" } });
    expect(await boardsIn(w.workspace)).toBe(before);

    const exact = Array.from({ length: BATCH_MAX_ENTRIES }, () => board().envelope);
    const okRes = await api.request("POST", "/v1/operations/batch", {
      login,
      body: { operations: exact },
    });
    expect(okRes.status).toBe(200);
    const results = (okRes.json as { results: BatchEntryResult[] }).results;
    expect(results).toHaveLength(BATCH_MAX_ENTRIES);
    expect(results.every((r) => r.status === "receipt" && r.receipt.outcome === "ACCEPTED")).toBe(
      true,
    );

    for (const body of [{}, { operations: [] }, { operations: "x" }, []]) {
      expect((await api.request("POST", "/v1/operations/batch", { login, body })).status).toBe(400);
    }
  });

  it("API_oversized_body_is_413", async () => {
    const login = api.login(w.human.id);
    // The server answers 413 and closes. Uploading the whole body anyway races that close: a reset
    // can discard the unread 413 (fetch then throws). So send no more than the server needs to
    // decide, read the status, and hang up; the response is then the only traffic.
    const limit = 1_048_576;
    const oversizedStatus = (path: string, how: "declared" | "streamed") =>
      new Promise<number | undefined>((resolve, reject) => {
        const req = httpRequest(
          api.origin + path,
          {
            method: "POST",
            headers: {
              origin: api.origin,
              cookie: login.cookie,
              "x-cboard-csrf": login.csrf,
              "content-type": "application/json",
              // Declared: the length alone is refused up front. Streamed: no length (chunked), so
              // the server counts bytes and refuses at limit + 1; the request is never ended.
              ...(how === "declared" ? { "content-length": String(limit + 10) } : {}),
            },
          },
          (res) => {
            res.resume();
            resolve(res.statusCode);
            req.destroy();
          },
        );
        req.setTimeout(5000, () => {
          req.destroy(new Error("timeout"));
        });
        req.on("error", reject);
        if (how === "streamed") req.write(Buffer.alloc(limit + 10, 120));
        else req.flushHeaders();
      });
    for (const path of ["/v1/operations", "/v1/operations/batch"])
      for (const how of ["declared", "streamed"] as const)
        expect(await oversizedStatus(path, how), `${how} ${path}`).toBe(413);
  });

  it("API_mixed_result_batch_stops_at_first_failure", async () => {
    const login = api.login(w.human.id);
    const first = board();
    const failing = w.envelope(
      "CreateBoard",
      { nope: 1 },
      { targets: [creating(newId(), "Board")] },
    );
    const third = board();
    const res = await api.request("POST", "/v1/operations/batch", {
      login,
      body: { operations: [first.envelope, failing, third.envelope] },
    });
    expect(res.status).toBe(200);
    const results = (res.json as { results: BatchEntryResult[] }).results;
    expect(results).toHaveLength(3);
    expect(results[0]).toMatchObject({ status: "receipt", receipt: { outcome: "ACCEPTED" } });
    expect(results[1]).toMatchObject({ status: "receipt", receipt: { outcome: "REJECTED" } });
    expect(results[2]).toEqual({ status: "not_attempted", blocked_by: failing.operation_id });
    expect(await operationsNamed(third.envelope.idempotency_key)).toBe(0);
    expect(await w.head("Board", first.boardId)).toBeTruthy();
  });

  it("API_batch_infrastructure_failure_is_transport_error_without_leaking", async () => {
    const failing = {
      submitAsHuman: (): Promise<Receipt> => Promise.reject(new Error("connection string leak")),
    };
    const flaky = await startApi(w, { service: failing });
    try {
      const login = flaky.login(w.human.id);
      const a = board().envelope;
      const b = board().envelope;
      const res = await flaky.request("POST", "/v1/operations/batch", {
        login,
        body: { operations: [a, b] },
      });
      expect(res.status).toBe(200);
      expect(res.json).toEqual({
        results: [
          { status: "transport_error", retryable: true },
          { status: "not_attempted", blocked_by: a.operation_id },
        ],
      });
      expect(res.text).not.toContain("leak");
      const single = await flaky.request("POST", "/v1/operations", { login, body: a });
      expect(single.status).toBe(500);
      expect(single.text).not.toContain("leak");
    } finally {
      await flaky.close();
    }
  });
});

describe("reads", () => {
  it("API_reads_return_evidence_loop_objects_scoped_to_workspace", async () => {
    const login = api.login(w.human.id);
    const graph = await w.seedGraph(1);
    const boardId = await w.seedBoard();
    const frameId = await w.seedFrame(boardId);
    const cardId = await w.seedCard(boardId, frameId);
    const base = `/v1/workspaces/${w.workspace}`;
    const get = (path: string, as = login) => api.request("GET", path, { login: as });

    const sources = await get(`${base}/sources`);
    expect(sources.status).toBe(200);
    expect((sources.json as { records: unknown[] }).records.length).toBeGreaterThan(0);

    const snapshots = await get(`${base}/snapshots`);
    const listed = (
      snapshots.json as { records: { id: string; content: Record<string, unknown> }[] }
    ).records;
    expect(listed.some((r) => r.id === graph.snapshotId)).toBe(true);
    expect(listed.every((r) => !("content" in r.content))).toBe(true);
    const snapshot = await get(`${base}/snapshots/${graph.snapshotId}`);
    expect(JSON.stringify(snapshot.json)).toContain("Aspirin reduces fever");

    const excerpts = await get(`${base}/excerpts?snapshot_id=${graph.snapshotId}`);
    expect(excerpts.json).toMatchObject({ records: [{ id: graph.excerptId }] });
    expect((await get(`${base}/claims/${graph.claimId}`)).status).toBe(200);
    const rels = await get(`${base}/relationships?claim_id=${graph.claimId}`);
    expect(rels.json).toMatchObject({ records: [{ id: graph.relationshipIds[0] }] });
    expect((await get(`${base}/claim-revisions?claim_id=${graph.claimId}`)).status).toBe(200);

    const contents = await get(`${base}/boards/${boardId}/contents`);
    expect(contents.status).toBe(200);
    expect(contents.json).toMatchObject({
      board: { id: boardId },
      frames: [{ id: frameId }],
      cards: [{ id: cardId }],
      truncated: false,
    });

    // Bad query shapes are refused, not ignored.
    expect((await get(`${base}/sources?limit=0`)).status).toBe(400);
    expect((await get(`${base}/sources?evil=1`)).status).toBe(400);
    expect((await get(`${base}/excerpts?snapshot_id=not-a-uuid`)).status).toBe(400);
    expect((await get(`${base}/nothing`)).status).toBe(404);

    // Another workspace: forbidden for a non-member, and ids from this one do not leak.
    const otherLogin = api.login(other.human.id);
    expect((await get(`${base}/sources`, otherLogin)).status).toBe(403);
    const otherBase = `/v1/workspaces/${other.workspace}`;
    expect((await get(`${otherBase}/snapshots/${graph.snapshotId}`, otherLogin)).status).toBe(404);
    expect((await get(`${otherBase}/boards/${boardId}/contents`, otherLogin)).status).toBe(404);
    expect((await get(`${otherBase}/snapshots`, otherLogin)).json).toMatchObject({ records: [] });
    // Their own session still cannot read a workspace they do not belong to.
    expect((await get(`${otherBase}/sources`)).status).toBe(403);
    expect((await get(`/v1/workspaces/${newId()}/sources`)).status).toBe(403);
  });

  it("API_stroke_chunks_are_returned_verbatim_and_workspace_scoped", async () => {
    const login = api.login(w.human.id);
    const boardId = await w.seedBoard();
    const strokeId = newId();
    const points = [
      { x: 1.5, y: 2, t: 0, pressure: 0.4 },
      { x: 3.25, y: 4.125, t: 8, pressure: 0.6 },
    ];
    for (let i = 0; i < 2; i++) {
      await w.ok(
        w.envelope(
          "AppendStrokeChunk",
          {
            stroke_id: strokeId,
            board_id: boardId,
            pointer_type: "pen",
            coordinate_space: "board",
            chunk: { id: newId(), index: i, points, digest: chunkDigest(points) },
          },
          {
            targets: [
              i === 0 ? creating(strokeId, "Stroke") : mutating(strokeId, "Stroke", i),
              mutating(boardId, "Board", 1),
            ],
          },
        ),
      );
    }
    const base = `/v1/workspaces/${w.workspace}/strokes/${strokeId}/chunks`;
    const res = await api.request("GET", base, { login });
    expect(res.status).toBe(200);
    const body = res.json as {
      chunks: { idx: number; points: unknown; digest: string }[];
      next_after_idx: number | null;
    };
    expect(body.chunks.map((c) => c.idx)).toEqual([0, 1]);
    expect(body.chunks[0]?.points).toEqual(points);
    expect(body.chunks[0]?.digest).toBe(chunkDigest(points));
    expect(body.next_after_idx).toBeNull();
    const paged = await api.request("GET", `${base}?limit=1`, { login });
    expect((paged.json as { next_after_idx: number }).next_after_idx).toBe(0);
    const rest = await api.request("GET", `${base}?after=0`, { login });
    expect((rest.json as { chunks: unknown[] }).chunks).toHaveLength(1);

    const otherLogin = api.login(other.human.id);
    const foreign = `/v1/workspaces/${other.workspace}/strokes/${strokeId}/chunks`;
    expect((await api.request("GET", foreign, { login: otherLogin })).status).toBe(404);
    expect((await api.request("GET", base, { login: otherLogin })).status).toBe(403);
  });
});

describe("ingest seam", () => {
  it("API_ingest_routes_are_501_until_registered_and_get_verified_context", async () => {
    const login = api.login(w.human.id);
    const path = `/v1/workspaces/${w.workspace}/ingest/url`;
    const body = { url: "https://x.example" };
    expect((await api.request("POST", path, { login, body })).status).toBe(501);

    const seen: { workspaceId: string; principal: string }[] = [];
    const wired = await startApi(w, {
      ingest: {
        url: (request) => {
          seen.push({ workspaceId: request.workspaceId, principal: request.session.principal_id });
          return Promise.resolve({ status: 202, body: { queued: true } });
        },
      },
    });
    try {
      const wl = wired.login(w.human.id);
      expect((await wired.request("POST", path, { login: wl, body })).status).toBe(202);
      expect(seen).toEqual([{ workspaceId: w.workspace, principal: w.human.id }]);
      // Same gates as every route: URL body limit (16 KiB), cross-site, membership.
      const big = await wired.request("POST", path, { login: wl, rawBody: "x".repeat(16_385) });
      expect(big.status).toBe(413);
      const cross = await wired.request("POST", path, {
        login: wl,
        body,
        headers: { origin: "https://evil.example" },
      });
      expect(cross.status).toBe(403);
      const denied = await wired.request("POST", path, {
        login: wired.login(other.human.id),
        body,
      });
      expect(denied.status).toBe(403);
      expect(seen).toHaveLength(1);
    } finally {
      await wired.close();
    }
  });
});

describe("construction", () => {
  it("API_rejects_short_session_secret", () => {
    expect(() =>
      createApiServer({
        db: w.db,
        service: new OperationService({ db: w.db, evaluator: new CedarAuthorizationEvaluator() }),
        sessionSecret: "short",
      }),
    ).toThrow(/at least 32 bytes/);
  });
});
