import { CedarAuthorizationEvaluator, PHASE0_POLICIES } from "@cboard/authorization";
import { newId, type AuthorizationEvaluator, type Uuid } from "@cboard/contracts";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { World, creating, mutating } from "./harness.js";

let w: World;
beforeEach(async () => {
  w = await World.create();
});
afterEach(async () => {
  await w.close();
});

const TEXT = "Aspirin reduces fever. Aspirin reduces pain.";

/** Agent proposal: source -> excerpt -> claim -> relationship, all Auto-eligible operations. */
async function submitGraphProposal() {
  const agent = w.agent;
  const sourceId = newId();
  const snapshotId = newId();
  const addSource = w.envelope(
    "AddSource",
    {
      source_id: sourceId,
      snapshot_id: snapshotId,
      source: { locator: { kind: "text", value: "fixture" }, identifiers: {}, rights: "test" },
      snapshot: {
        retrieved_at: "2026-10-26T00:00:00Z",
        parser_version: "p1",
        rights: "test",
        media_type: "text/plain",
        text: TEXT,
      },
    },
    {
      actor: agent,
      targets: [creating(snapshotId, "SourceSnapshot"), creating(sourceId, "Source")],
    },
  );
  const excerpt = w.excerptEnvelope(snapshotId, "Aspirin reduces fever", {}, agent);
  const claim = w.claimEnvelope("Aspirin helps", agent);
  const rel = w.relationshipEnvelope(excerpt.excerptId, claim.claimId, 1, agent);
  const proposalId = newId();
  const ids = [addSource, excerpt.envelope, claim.envelope, rel.envelope].map(
    (e) => e.operation_id,
  );
  await w.ok(
    w.proposalEnvelope(proposalId, [
      { envelope: addSource },
      { envelope: excerpt.envelope, depends_on: [addSource.operation_id] },
      { envelope: claim.envelope },
      {
        envelope: rel.envelope,
        depends_on: [excerpt.envelope.operation_id, claim.envelope.operation_id],
      },
    ]),
  );
  return {
    proposalId,
    ids,
    digest: await w.digestOf(proposalId),
    relationshipId: rel.relationshipId,
    claimId: claim.claimId,
  };
}

async function setup() {
  const job = await w.seedJob();
  const policy = await w.seedAutoPolicy();
  const proposal = await submitGraphProposal();
  const apply = (key?: string) => {
    const env = w.autoApplyEnvelope(
      proposal.proposalId,
      1,
      proposal.digest,
      proposal.ids,
      { id: policy.id, revision: 1 },
      job,
    );
    return key ? { ...env, idempotency_key: key } : env;
  };
  return { job, policy, proposal, apply };
}

async function lastCommitEffect(): Promise<string> {
  const result = await w.owner.query<{ effect: string }>(
    `SELECT effect FROM commits WHERE workspace_id = $1 ORDER BY sequence DESC LIMIT 1`,
    [w.workspace],
  );
  return result.rows[0]?.effect ?? "none";
}

describe("Auto path", () => {
  it("INV18_auto_no_human_review: success creates no Review and everything stays unreviewed", async () => {
    const { proposal, apply } = await setup();
    const reviews = await w.revisions("Review");
    const receipt = await w.ok(apply());
    expect(receipt).toMatchObject({ effect: "active_graph", proposal_state: "APPLIED" });
    expect(await w.revisions("Review")).toBe(reviews);
    expect(await w.revisions("Approval")).toBe(0);
    expect(
      (await w.head("EvidenceRelationship", proposal.relationshipId)).content["review_status"],
    ).toBe("unreviewed");
    expect(
      (
        await w.head(
          "Excerpt",
          (receipt.results.find((r) => r.kind === "Excerpt") as { id: Uuid }).id,
        )
      ).content["anchor_state"],
    ).toBe("resolved");
    const commit = await w.owner.query<{ authority_ref: unknown }>(
      `SELECT authority_ref FROM commits WHERE workspace_id = $1 AND id = $2`,
      [w.workspace, receipt.commit_id],
    );
    expect(commit.rows[0]?.authority_ref).toMatchObject({ kind: "Auto" });
  });

  it("T12_INV26_policy_error_manual_handoff: allow-plus-error yields one governance commit and zero graph writes", async () => {
    const { proposal, apply } = await setup();
    // Real Cedar: a permit that always evaluates with an error alongside the normal permits.
    w.useEvaluator(
      new CedarAuthorizationEvaluator(
        `${PHASE0_POLICIES}\npermit (principal, action, resource) when { context.missing > 1 };`,
      ),
    );
    const before = {
      commits: await w.commits(),
      outbox: await w.outbox(),
      graph: await w.graphRevisions(),
    };
    const request = apply();
    const receipt = await w.ok(request);
    expect(receipt).toMatchObject({
      effect: "governance",
      proposal_state: "NEEDS_REVIEW",
      reason_codes: expect.arrayContaining(["POLICY_EVALUATION_ERROR"]) as string[],
    });
    expect(await w.commits()).toBe(before.commits + 1);
    expect(await w.outbox()).toBe(before.outbox + 1);
    expect(await lastCommitEffect()).toBe("governance");
    expect(await w.graphRevisions()).toBe(before.graph);
    expect(await w.revisions("Review")).toBe(0);
    expect(await w.revisions("Approval")).toBe(0);
    expect((await w.head("Proposal", proposal.proposalId)).content["state"]).toBe("NEEDS_REVIEW");

    // Idempotent replay: still exactly one handoff commit.
    const replay = await w.ok({ ...request, operation_id: newId() });
    expect(replay.commit_id).toBe(receipt.commit_id);
    expect(await w.commits()).toBe(before.commits + 1);
  });

  it("T12 variant: an evaluator that throws is an error, never an allow", async () => {
    const { apply } = await setup();
    const throwing: AuthorizationEvaluator = {
      evaluate() {
        throw new Error("cedar crashed");
      },
    };
    w.useEvaluator(throwing);
    const before = await w.graphRevisions();
    const receipt = await w.ok(apply());
    expect(receipt).toMatchObject({ proposal_state: "NEEDS_REVIEW", effect: "governance" });
    expect(receipt.reason_codes).toContain("POLICY_EVALUATION_ERROR");
    expect(await w.graphRevisions()).toBe(before);
  });

  it("an error during Manual authorization grants nothing and leaves the proposal alone", async () => {
    const submitted = await w.submitClaimProposal();
    const digest = await w.digestOf(submitted.proposalId);
    const approval = w.approveEnvelope(submitted.proposalId, 1, {
      patch_digest: digest,
      opIds: [submitted.opId],
    });
    await w.ok(approval.envelope);
    w.useEvaluator({ evaluate: () => ({ decision: "allow", errors: ["boom"] }) });
    const receipt = await w.call(
      w.manualApplyEnvelope(submitted.proposalId, 2, digest, [submitted.opId], approval.approvalId),
    );
    expect(receipt).toMatchObject({ outcome: "REJECTED", reason_code: "AUTHORIZATION_ERROR" });
    expect((await w.head("Proposal", submitted.proposalId)).content["state"]).toBe("APPROVED");
    expect(await w.graphRevisions()).toBe(0);
  });

  it("NEEDS_REVIEW cannot be retried as Auto; a human approval then Manual apply proceeds", async () => {
    const { proposal, policy, job } = await setup();
    w.useEvaluator({ evaluate: () => ({ decision: "allow", errors: ["boom"] }) });
    const first = w.autoApplyEnvelope(
      proposal.proposalId,
      1,
      proposal.digest,
      proposal.ids,
      { id: policy.id, revision: 1 },
      job,
    );
    await w.ok(first);

    const retry = w.autoApplyEnvelope(
      proposal.proposalId,
      2,
      proposal.digest,
      proposal.ids,
      { id: policy.id, revision: 1 },
      job,
    );
    expect(await w.call(retry)).toMatchObject({ outcome: "REJECTED" });
    expect(await w.graphRevisions()).toBe(0);

    w.useEvaluator(new CedarAuthorizationEvaluator());
    const approval = w.approveEnvelope(proposal.proposalId, 2, {
      patch_digest: proposal.digest,
      opIds: proposal.ids,
    });
    await w.ok(approval.envelope);
    const applied = await w.ok(
      w.manualApplyEnvelope(
        proposal.proposalId,
        3,
        proposal.digest,
        proposal.ids,
        approval.approvalId,
      ),
    );
    expect(applied.proposal_state).toBe("APPLIED");
  });

  it("losing actor authentication yields REJECTED, not a handoff", async () => {
    const { apply } = await setup();
    await w.removeMember(w.agent);
    const commits = await w.commits();
    expect(await w.call(apply())).toMatchObject({
      outcome: "REJECTED",
      reason_code: "UNAUTHENTICATED",
    });
    expect(await w.commits()).toBe(commits);
  });

  it("a stale proposal revision is CONFLICTED, not a handoff", async () => {
    const { proposal, policy, job } = await setup();
    const stale = w.autoApplyEnvelope(
      proposal.proposalId,
      5,
      proposal.digest,
      proposal.ids,
      { id: policy.id, revision: 1 },
      job,
    );
    expect(
      await w.call({ ...stale, targets: [mutating(proposal.proposalId, "Proposal", 5)] }),
    ).toMatchObject({
      outcome: "CONFLICTED",
      reason_code: "STALE_PRECONDITION",
    });
  });
});

describe("INV16_auto_authority_at_commit", () => {
  const cases: {
    name: string;
    code: string;
    seed?: { grant?: Record<string, unknown>; lease?: Record<string, unknown> };
    policy?: Record<string, unknown>;
    barrier?: (ctx: {
      policyId: Uuid;
      policyContent: Record<string, unknown>;
      jobId: Uuid;
      jobContent: Record<string, unknown>;
    }) => Promise<void>;
  }[] = [];

  cases.push(
    {
      name: "policy revoked at the commit barrier",
      code: "POLICY_DENIED",
      barrier: async (c) => {
        await w.reviseFixture("AutoPolicy", c.policyId, 2, {
          ...c.policyContent,
          revoked_at: "2026-10-26T00:00:00Z",
        });
      },
    },
    {
      name: "policy revision changed at the barrier",
      code: "POLICY_REVISION_CHANGED",
      barrier: async (c) => {
        await w.reviseFixture("AutoPolicy", c.policyId, 2, { ...c.policyContent });
      },
    },
    {
      name: "policy expired",
      code: "POLICY_EXPIRED",
      policy: { expires_at: "2020-01-01T00:00:00Z" },
    },
    {
      name: "grant revoked at the barrier",
      code: "GRANT_REVOKED",
      barrier: async (c) => {
        const grant = c.jobContent["grant"] as Record<string, unknown>;
        await w.reviseFixture("Job", c.jobId, 2, {
          ...c.jobContent,
          grant: { ...grant, revoked_at: "2026-10-26T00:00:00Z" },
        });
      },
    },
    {
      name: "grant expired",
      code: "GRANT_EXPIRED",
      seed: { grant: { expires_at: "2020-01-01T00:00:00Z" } },
    },
    {
      name: "grant exhausted",
      code: "GRANT_EXHAUSTED",
      seed: {
        grant: {
          budget: { operations_applied: { used: 10, max: 10 }, commits: { used: 0, max: 10 } },
        },
      },
    },
    {
      name: "malformed grant counter fails closed",
      code: "GRANT_EXHAUSTED",
      seed: {
        grant: { budget: { operations_applied: { used: 0 }, commits: { used: 0, max: 9 } } },
      },
    },
    {
      name: "grant revision changed at the barrier",
      code: "GRANT_REVISION_CHANGED",
      barrier: async (c) => {
        const grant = c.jobContent["grant"] as Record<string, unknown>;
        await w.reviseFixture("Job", c.jobId, 2, {
          ...c.jobContent,
          grant: { ...grant, revision: 2 },
        });
      },
    },
    {
      name: "lease expired",
      code: "LEASE_STALE",
      seed: { lease: { expires_at: "2020-01-01T00:00:00Z" } },
    },
    {
      name: "lease fenced out at the barrier",
      code: "LEASE_STALE",
      barrier: async (c) => {
        const lease = c.jobContent["lease"] as Record<string, unknown>;
        await w.reviseFixture("Job", c.jobId, 2, {
          ...c.jobContent,
          lease: { ...lease, fencing_token: 99 },
        });
      },
    },
    {
      name: "initiating user removed at the barrier",
      code: "PERMISSION_REVOKED",
      barrier: async () => {
        await w.removeMember(w.human);
      },
    },
    { name: "protected target kind", code: "PROTECTED_TARGET", policy: { protected: ["Claim"] } },
    {
      name: "ops-per-commit limit",
      code: "LIMIT_EXCEEDED",
      policy: { limits: { max_cards_per_batch: 5, max_ops_per_commit: 2 } },
    },
    {
      name: "operation not allowed by policy",
      code: "POLICY_DENIED",
      policy: { allowed_operations: ["CreateClaim"] },
    },
  );

  for (const c of cases) {
    it(`${c.name} -> NEEDS_REVIEW (${c.code}) with no graph writes`, async () => {
      const job = await w.seedJob(c.seed);
      const policy = await w.seedAutoPolicy(c.policy);
      const proposal = await submitGraphProposal();
      if (c.barrier) {
        const barrier = c.barrier;
        w.useHooks({
          beforeRecheck: async (name) => {
            if (name === "ApplyProposal") {
              await barrier({
                policyId: policy.id,
                policyContent: policy.content,
                jobId: job.jobId,
                jobContent: job.content,
              });
            }
          },
        });
      }
      const before = { graph: await w.graphRevisions(), commits: await w.commits() };
      const receipt = await w.ok(
        w.autoApplyEnvelope(
          proposal.proposalId,
          1,
          proposal.digest,
          proposal.ids,
          { id: policy.id, revision: 1 },
          job,
        ),
      );
      expect(receipt).toMatchObject({ effect: "governance", proposal_state: "NEEDS_REVIEW" });
      expect(receipt.reason_codes).toContain(c.code);
      expect(await w.graphRevisions()).toBe(before.graph);
      // Barrier fixtures write their own fixture commits, so count the commits carrying this operation.
      const carrying = await w.owner.query<{ effect: string }>(
        `SELECT effect FROM commits WHERE workspace_id = $1 AND $2 = ANY(operation_ids)`,
        [w.workspace, receipt.operation_id],
      );
      expect(carrying.rows).toEqual([{ effect: "governance" }]);
      expect(before.commits).toBeGreaterThan(0);
    });
  }

  it("T11b_grant_exhausted_through_use: applies consume operations and commits until GRANT_EXHAUSTED", async () => {
    const job = await w.seedJob({
      grant: {
        budget: { operations_applied: { used: 0, max: 4 }, commits: { used: 0, max: 10 } },
      },
    });
    const policy = await w.seedAutoPolicy();
    const apply = async () => {
      const proposal = await submitGraphProposal();
      return w.ok(
        w.autoApplyEnvelope(
          proposal.proposalId,
          1,
          proposal.digest,
          proposal.ids,
          { id: policy.id, revision: 1 },
          job,
        ),
      );
    };

    expect(await apply()).toMatchObject({ effect: "active_graph", proposal_state: "APPLIED" });
    const consumed = await w.head("Job", job.jobId);
    expect(consumed.content["grant"]).toMatchObject({
      revision: 1,
      budget: { operations_applied: { used: 4, max: 4 }, commits: { used: 1, max: 10 } },
    });

    const graph = await w.graphRevisions();
    const second = await apply();
    expect(second).toMatchObject({ effect: "governance", proposal_state: "NEEDS_REVIEW" });
    expect(second.reason_codes).toEqual(["GRANT_EXHAUSTED"]);
    expect(await w.graphRevisions()).toBe(graph);
    expect((await w.head("Job", job.jobId)).revision).toBe(consumed.revision);
  });

  it("an applying worker on a different job cannot spend this job's grant (GRANT_MISSING)", async () => {
    const { apply } = await setup();
    const env = apply();
    const otherJob = newId();
    const receipt = await w.ok({
      ...env,
      actor: { ...env.actor, job_id: otherJob },
      causation: { ...env.causation, job_id: otherJob },
    });
    expect(receipt).toMatchObject({ effect: "governance", proposal_state: "NEEDS_REVIEW" });
    expect(receipt.reason_codes).toContain("GRANT_MISSING");
  });

  it("a ReviseClaim in the patch is a structural warning that routes Auto to Manual", async () => {
    const graph = await w.seedGraph(1);
    const job = await w.seedJob();
    const policy = await w.seedAutoPolicy({
      allowed_operations: ["ReviseClaim"],
    });
    await w.reviseFixture("Job", job.jobId, 2, {
      ...job.content,
      grant: { ...job.grant, allowed_operations: ["ReviseClaim"] },
    });
    const revisionId = newId();
    const revise = w.envelope(
      "ReviseClaim",
      {
        claim_id: graph.claimId,
        claim_revision_id: revisionId,
        text: "agent revision",
        scope: "all",
      },
      {
        actor: w.agent,
        targets: [mutating(graph.claimId, "Claim", 1), creating(revisionId, "ClaimRevision")],
      },
    );
    const proposalId = newId();
    await w.ok(w.proposalEnvelope(proposalId, [{ envelope: revise }]));
    const digest = await w.digestOf(proposalId);
    const receipt = await w.ok(
      w.autoApplyEnvelope(
        proposalId,
        1,
        digest,
        [revise.operation_id],
        { id: policy.id, revision: 1 },
        { ...job, grantRevision: 1 },
      ),
    );
    expect(receipt.reason_codes).toContain("STRUCTURAL_WARNING");
    expect((await w.head("Claim", graph.claimId)).revision).toBe(1);
  });

  it("a child failing at apply is REJECTED with a full rollback, not a partial application", async () => {
    const job = await w.seedJob();
    const policy = await w.seedAutoPolicy();
    const excerpt = w.excerptEnvelope(newId(), "no such snapshot", {}, w.agent);
    const claim = w.claimEnvelope("would be written first", w.agent);
    const proposalId = newId();
    await w.ok(
      w.proposalEnvelope(proposalId, [
        { envelope: claim.envelope },
        { envelope: excerpt.envelope, depends_on: [claim.envelope.operation_id] },
      ]),
    );
    const digest = await w.digestOf(proposalId);
    const receipt = await w.call(
      w.autoApplyEnvelope(
        proposalId,
        1,
        digest,
        [claim.envelope.operation_id, excerpt.envelope.operation_id],
        { id: policy.id, revision: 1 },
        job,
      ),
    );
    expect(receipt).toMatchObject({ outcome: "REJECTED", reason_code: "REFERENCE_MISSING" });
    expect(await w.graphRevisions()).toBe(0);
    expect((await w.head("Proposal", proposalId)).content["state"]).toBe("SUBMITTED");
  });
});

describe("Auto apply attribution", () => {
  it("INV9_auto_apply_only_own_proposals: another agent cannot Auto-apply a proposal it did not generate", async () => {
    const { proposal, policy, job } = await setup();
    const other = { kind: "agent" as const, id: newId(), job_id: newId() };
    await w.addMember(other);
    const env = w.autoApplyEnvelope(
      proposal.proposalId,
      1,
      proposal.digest,
      proposal.ids,
      { id: policy.id, revision: 1 },
      job,
    );
    const graph = await w.graphRevisions();
    const receipt = await w.call({ ...env, actor: other });
    expect(receipt).toMatchObject({
      outcome: "ACCEPTED",
      effect: "governance",
      proposal_state: "NEEDS_REVIEW",
    });
    expect(await w.graphRevisions()).toBe(graph);
  });
});
