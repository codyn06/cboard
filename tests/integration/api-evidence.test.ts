import { newId, type Uuid } from "@cboard/contracts";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { startApi, type Login, type RunningApi } from "./api-helpers.js";
import { assessEnvelope, reviewEnvelope, reviseClaimEnvelope } from "./evidence-helpers.js";
import { World } from "./harness.js";

let w: World;
let api: RunningApi;
let a: Login;
let b: Login;
let otherWorkspace: Uuid;
let otherHuman: Uuid;

beforeAll(async () => {
  w = await World.create();
  api = await startApi(w);
  a = api.login(w.human.id);
  // User B is a real member of a different workspace and of nothing in workspace A.
  otherWorkspace = newId();
  otherHuman = newId();
  await w.owner.query(
    `INSERT INTO workspace_members (workspace_id, principal_id, kind) VALUES ($1, $2, 'human')`,
    [otherWorkspace, otherHuman],
  );
  b = api.login(otherHuman);
});
afterAll(async () => {
  await api.close();
  await w.close();
});

const ws = (workspace: Uuid, rest: string) => `/v1/workspaces/${workspace}/${rest}`;

function post(login: Login | null, envelope: unknown) {
  return api.request("POST", "/v1/operations", { login, body: envelope });
}

interface Rec {
  revision: number;
  content: Record<string, unknown>;
}

describe("API_evidence_reads (membership-scoped)", () => {
  it("lists only the workspaces the session principal belongs to", async () => {
    const mine = await api.request("GET", "/v1/workspaces", { login: a });
    expect(mine.status).toBe(200);
    expect(mine.json).toEqual({ workspace_ids: [w.workspace] });
    const theirs = await api.request("GET", "/v1/workspaces", { login: b });
    expect(theirs.json).toEqual({ workspace_ids: [otherWorkspace] });
    expect((await api.request("GET", "/v1/workspaces")).status).toBe(401);
  });

  it("serves sources, snapshots, structure, excerpts, claims, relationships and reviews to a member", async () => {
    const seed = await w.seedGraph(1);
    const relId = seed.relationshipIds[0] as Uuid;
    await w.ok(reviewEnvelope(w, relId, 1).envelope);

    const snapshots = await api.request("GET", ws(w.workspace, "snapshots"), { login: a });
    expect(snapshots.status).toBe(200);
    const listed = (snapshots.json as { records: Rec[] }).records;
    expect(listed.length).toBeGreaterThan(0);
    // Large bodies are omitted from lists and returned by id.
    expect(JSON.stringify(listed)).not.toContain("Aspirin reduces fever");
    const one = await api.request("GET", ws(w.workspace, `snapshots/${seed.snapshotId}`), {
      login: a,
    });
    expect(JSON.stringify(one.json)).toContain("Aspirin reduces fever");

    const structure = await api.request(
      "GET",
      ws(w.workspace, `snapshots/${seed.snapshotId}/structure`),
      { login: a },
    );
    expect(structure.status).toBe(200);
    expect(structure.json).toMatchObject({ snapshot_id: seed.snapshotId });

    for (const slug of ["sources", "excerpts", "claims", "claim-revisions", "relationships"]) {
      const response = await api.request("GET", ws(w.workspace, slug), { login: a });
      expect(response.status, slug).toBe(200);
      expect((response.json as { records: unknown[] }).records.length, slug).toBeGreaterThan(0);
    }
    const reviews = await api.request(
      "GET",
      ws(w.workspace, `reviews?target_relationship_id=${relId}`),
      { login: a },
    );
    expect(reviews.status).toBe(200);
    const records = (reviews.json as { records: Rec[] }).records;
    expect(records).toHaveLength(1);
    expect(records[0]?.content["target"]).toMatchObject({ id: relId, revision: 1 });

    await w.ok(reviseClaimEnvelope(w, seed.claimId, 1, "Aspirin helps fever").envelope);
    const history = await api.request("GET", ws(w.workspace, `relationships/${relId}/history`), {
      login: a,
    });
    expect(history.status).toBe(200);
    const revisions = (history.json as { revisions: Rec[] }).revisions;
    // The review judged revision 1, which stays bound to claim revision 1 after the reword.
    expect(revisions.map((r) => r.revision)).toEqual([1, 2, 3]);
    expect(revisions[1]?.content["claim_ref"]).toMatchObject({ revision: 1 });
    expect(revisions[2]?.content["assessment_state"]).toBe("needs_reassessment");
  });
});

describe("API_evidence_isolation (user B learns nothing about user A's workspace)", () => {
  const READS = [
    "sources",
    "snapshots",
    "excerpts",
    "claims",
    "claim-revisions",
    "relationships",
    "reviews",
    "boards",
  ];

  it("every read is 403 with the same body as an unknown workspace", async () => {
    const unknown = await api.request("GET", ws(newId(), "claims"), { login: b });
    expect(unknown.status).toBe(403);
    for (const slug of READS) {
      const foreign = await api.request("GET", ws(w.workspace, slug), { login: b });
      expect(foreign.status, slug).toBe(403);
      expect(foreign.text, slug).toBe(unknown.text);
    }
    const seed = await w.seedGraph(1);
    for (const path of [
      `snapshots/${seed.snapshotId}`,
      `snapshots/${seed.snapshotId}/structure`,
      `excerpts/${seed.excerptId}`,
      `claims/${seed.claimId}`,
      `relationships/${seed.relationshipIds[0] as Uuid}`,
      `relationships/${seed.relationshipIds[0] as Uuid}/history`,
    ]) {
      const foreign = await api.request("GET", ws(w.workspace, path), { login: b });
      expect(foreign.status, path).toBe(403);
      expect(foreign.text, path).toBe(unknown.text);
    }
  });

  it("A's ids are not found through B's own workspace, identically to ids that never existed", async () => {
    const seed = await w.seedGraph(1);
    const real = await api.request("GET", ws(otherWorkspace, `claims/${seed.claimId}`), {
      login: b,
    });
    const absent = await api.request("GET", ws(otherWorkspace, `claims/${newId()}`), { login: b });
    expect(real.status).toBe(404);
    expect(real.text).toBe(absent.text);
    const structure = await api.request(
      "GET",
      ws(otherWorkspace, `snapshots/${seed.snapshotId}/structure`),
      { login: b },
    );
    expect(structure.status).toBe(404);
    const list = await api.request("GET", ws(otherWorkspace, "claims"), { login: b });
    expect(list.json).toMatchObject({ records: [] });
  });

  it("operations in A's workspace are refused for B, whoever the envelope names as actor", async () => {
    const seed = await w.seedGraph(1);
    const before = await w.revisions("ClaimRevision");
    const reword = reviseClaimEnvelope(w, seed.claimId, 1, "B rewrites A").envelope;
    expect((await post(b, reword)).status).toBe(403);
    // Forging A as the actor still goes through B's session: refused at membership.
    const forged = { ...reword, operation_id: newId(), idempotency_key: `forged-${newId()}` };
    expect((await post(b, forged)).status).toBe(403);
    // B naming itself as actor in A's workspace is refused too.
    const self = {
      ...forged,
      operation_id: newId(),
      idempotency_key: `self-${newId()}`,
      actor: { kind: "human", id: otherHuman, job_id: null },
      on_behalf_of: otherHuman,
    };
    expect((await post(b, self)).status).toBe(403);
    expect((await post(null, reword)).status).toBe(401);
    expect(await w.revisions("ClaimRevision")).toBe(before);
  });
});

describe("API_evidence_assess (HTTP-level AssessRelationship, INV-27, INV-18)", () => {
  async function flagged() {
    const seed = await w.seedGraph(1);
    const relId = seed.relationshipIds[0] as Uuid;
    expect((await post(a, reviewEnvelope(w, relId, 1).envelope)).status).toBe(200);
    const reword = reviseClaimEnvelope(w, seed.claimId, 1, "Aspirin helps fever");
    expect((await post(a, reword.envelope)).status).toBe(200);
    return { ...seed, relId, head: await w.head("EvidenceRelationship", relId) };
  }

  async function relationship(relId: Uuid): Promise<Rec> {
    const response = await api.request("GET", ws(w.workspace, `relationships/${relId}`), {
      login: a,
    });
    return (response.json as { record: Rec }).record;
  }

  it("T6_http_assess_current_clears_flag: the flag clears; the review stays on its original binding", async () => {
    const c = await flagged();
    expect(c.head.content["assessment_state"]).toBe("needs_reassessment");
    const response = await post(
      a,
      assessEnvelope(w, c.relId, c.claimId, {
        relationship: c.head.revision,
        claim: 2,
        assessed: 2,
      }),
    );
    expect(response.status).toBe(200);
    const receipt = (response.json as { receipt: { outcome: string; assessment: unknown } })
      .receipt;
    expect(receipt.outcome).toBe("ACCEPTED");
    expect(receipt.assessment).toMatchObject({
      kind: "assessed_current",
      assessed_claim_revision: 2,
    });
    const record = await relationship(c.relId);
    expect(record.content).toMatchObject({
      assessment_state: "current",
      review_status: "reviewed",
      claim_ref: { id: c.claimId, revision: 2 },
    });
    expect(record.revision).toBe(c.head.revision + 1);
  });

  it("T6_http_assess_historical_keeps_flag: an older revision appends a bound revision but does not clear", async () => {
    const c = await flagged();
    const second = reviseClaimEnvelope(w, c.claimId, 2, "Aspirin helps fever a lot");
    expect((await post(a, second.envelope)).status).toBe(200);
    const response = await post(
      a,
      assessEnvelope(w, c.relId, c.claimId, {
        relationship: c.head.revision,
        claim: 3,
        assessed: 2,
      }),
    );
    expect(response.status).toBe(200);
    const receipt = (response.json as { receipt: { assessment: unknown } }).receipt;
    expect(receipt.assessment).toMatchObject({
      kind: "assessed_historical",
      relationship_revision: c.head.revision + 1,
      assessed_claim_revision: 2,
      claim_head_revision: 3,
    });
    const record = await relationship(c.relId);
    expect(record.revision).toBe(c.head.revision + 1);
    expect(record.content).toMatchObject({
      assessment_state: "needs_reassessment",
      claim_ref: { id: c.claimId, revision: 2 },
      review_status: "reviewed",
    });
    // The review keeps its original binding in the revision history (INV-27).
    const history = await api.request("GET", ws(w.workspace, `relationships/${c.relId}/history`), {
      login: a,
    });
    const revisions = (history.json as { revisions: Rec[] }).revisions;
    expect(revisions.map((r) => r.revision)).toEqual([1, 2, 3, 4]);
    expect(revisions.map((r) => (r.content["claim_ref"] as { revision: number }).revision)).toEqual(
      [1, 1, 1, 2],
    );
  });

  it("T14_http_assess_requires_csrf: a mutating call without the CSRF token is refused", async () => {
    const c = await flagged();
    const envelope = assessEnvelope(w, c.relId, c.claimId, {
      relationship: c.head.revision,
      claim: 2,
      assessed: 2,
    });
    const noCsrf = await api.request("POST", "/v1/operations", {
      login: a,
      body: envelope,
      headers: { "x-cboard-csrf": undefined },
    });
    expect(noCsrf.status).toBe(403);
    expect((await w.head("EvidenceRelationship", c.relId)).content["assessment_state"]).toBe(
      "needs_reassessment",
    );
  });
});
