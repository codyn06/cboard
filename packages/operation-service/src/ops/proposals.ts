import {
  HANDOFF_REASON_CODES,
  type HandoffReasonCode,
  type OperationEnvelope,
  type ProposalState,
  type RecordKind,
  type Uuid,
  type ValidationReport,
} from "@cboard/contracts";
import type { RecordRow } from "@cboard/postgres";
import { digestOf } from "../canonical.js";
import { checkTargets, makeCtx } from "../ctx.js";
import { parseEnvelope } from "../envelope.js";
import { OpFailure, conflict, reject } from "../errors.js";
import { Obj } from "../payload.js";
import type { ChildRecord, OpCtx, OpDef, RunResult } from "../types.js";
import { PROPOSAL_CHILD_OPERATIONS, topoOrder, type PatchInput } from "../validator.js";

interface ReliedTarget {
  kind: RecordKind;
  id: Uuid;
  revision: number | null;
}

interface ProposalContent {
  generated_by: { kind: "human" | "agent"; id: Uuid };
  job_id: Uuid | null;
  operations: OperationEnvelope[];
  dependencies: { operation_id: Uuid; depends_on: Uuid[] }[];
  relied_targets: ReliedTarget[];
  patch_revision: number;
  patch_digest: string;
  supersedes_proposal_id: Uuid | null;
  state: ProposalState;
  reason_codes: HandoffReasonCode[];
  validation_report: ValidationReport;
  applied_operation_ids: Uuid[];
  reject_reason?: string;
}

const asProposal = (row: RecordRow): ProposalContent => row.content as unknown as ProposalContent;
const toContent = (p: ProposalContent): Record<string, unknown> => ({ ...p });

const OPEN_STATES: ProposalState[] = ["SUBMITTED", "BLOCKED", "NEEDS_REVIEW", "APPROVED"];

function patchDigest(p: Pick<ProposalContent, "operations" | "dependencies" | "relied_targets">) {
  return digestOf({
    operations: p.operations,
    dependencies: [...p.dependencies].sort((a, b) => (a.operation_id < b.operation_id ? -1 : 1)),
    relied_targets: [...p.relied_targets].sort((a, b) => (a.id < b.id ? -1 : 1)),
  });
}

function depMap(p: ProposalContent): Map<Uuid, Uuid[]> {
  return new Map(p.dependencies.map((d) => [d.operation_id, d.depends_on]));
}

/** Rejects superseded proposals first so callers get the precise reason code. */
async function loadProposal(ctx: OpCtx, id: Uuid): Promise<{ row: RecordRow; p: ProposalContent }> {
  const row = await ctx.require("Proposal", id);
  const p = asProposal(row);
  if (p.state === "SUPERSEDED") throw reject("PROPOSAL_SUPERSEDED", `proposal ${id} is superseded`);
  return { row, p };
}

function checkSelection(p: ProposalContent, selected: Uuid[]): void {
  if (selected.length === 0) throw reject("PAYLOAD_INVALID", "select at least one operation");
  const known = new Set(p.operations.map((o) => o.operation_id));
  const applied = new Set(p.applied_operation_ids);
  const chosen = new Set(selected);
  for (const id of selected) {
    if (!known.has(id)) throw reject("PAYLOAD_INVALID", `operation ${id} is not in the patch`);
    if (applied.has(id)) throw reject("PAYLOAD_INVALID", `operation ${id} is already applied`);
  }
  const deps = depMap(p);
  for (const id of selected) {
    for (const d of deps.get(id) ?? []) {
      if (!chosen.has(d) && !applied.has(d)) {
        throw reject(
          "REFERENCE_MISSING",
          `operation ${id} needs ${d}: dependency closure is incomplete`,
        );
      }
    }
  }
}

async function currentRevisionsOf(ctx: OpCtx, targets: ReliedTarget[]) {
  const out: { kind: RecordKind; id: Uuid; revision: number | null }[] = [];
  for (const t of targets) {
    const row = await ctx.current(t.kind, t.id);
    out.push({ kind: t.kind, id: t.id, revision: row?.revision ?? null });
  }
  return out;
}

export const submitProposal: OpDef = {
  action: "propose",
  isolation: "SERIALIZABLE",
  effect: "governance",
  prepare(raw) {
    const o = new Obj(raw, "payload");
    const proposalId = o.uuid("proposal_id");
    const supersedes = o.optUuid("supersedes_proposal_id");
    const operations = o.arr("operations").map((e, i) => {
      try {
        return parseEnvelope(e, `payload.operations[${String(i)}]`);
      } catch (error) {
        if (error instanceof OpFailure && error.failure.outcome === "REJECTED") {
          throw reject("PAYLOAD_INVALID", error.failure.explanation);
        }
        throw error;
      }
    });
    const dependencies = o.arr("dependencies").map((d, i) => {
      const dep = new Obj(d, `payload.dependencies[${String(i)}]`);
      const parsed = {
        operation_id: dep.uuid("operation_id"),
        depends_on: dep.arr("depends_on").map((x, j) => {
          const holder = new Obj(
            { v: x },
            `payload.dependencies[${String(i)}].depends_on[${String(j)}]`,
          );
          return holder.uuid("v");
        }),
      };
      dep.done();
      return parsed;
    });
    const relied = o.arr("relied_targets").map((t, i) => {
      const r = new Obj(t, `payload.relied_targets[${String(i)}]`);
      const parsed: ReliedTarget = {
        kind: r.str("kind") as RecordKind,
        id: r.uuid("id"),
        revision: r.has("revision") ? r.int("revision", 1) : null,
      };
      r.done();
      return parsed;
    });
    o.done();
    return {
      writes: [
        { kind: "Proposal", id: proposalId, mode: "create" },
        ...(supersedes
          ? [{ kind: "Proposal" as const, id: supersedes, mode: "update" as const }]
          : []),
      ],
      resourceId: proposalId,
      async run(ctx) {
        const actor = ctx.env.actor;
        const patch: PatchInput = {
          workspace_id: ctx.env.workspace_id,
          generator: actor.id,
          operations,
          dependencies,
        };
        const report = ctx.deps.validator.validate(patch);
        const state: ProposalState = report.conforms ? "SUBMITTED" : "BLOCKED";
        if (supersedes) {
          const old = await ctx.require("Proposal", supersedes);
          const oldContent = asProposal(old);
          if (!OPEN_STATES.includes(oldContent.state)) {
            throw reject("PAYLOAD_INVALID", `a ${oldContent.state} proposal cannot be superseded`);
          }
          if (actor.kind === "agent" && oldContent.generated_by.id !== actor.id) {
            throw reject("AUTHORIZATION_DENIED", "an agent may supersede only its own proposals");
          }
          await ctx.revise("Proposal", supersedes, old.revision, {
            ...old.content,
            state: "SUPERSEDED",
          });
        }
        const content: ProposalContent = {
          generated_by: { kind: actor.kind, id: actor.id },
          job_id: actor.job_id,
          operations,
          dependencies,
          relied_targets: relied,
          patch_revision: 1,
          patch_digest: patchDigest({ operations, dependencies, relied_targets: relied }),
          supersedes_proposal_id: supersedes,
          state,
          reason_codes: [],
          validation_report: report,
          applied_operation_ids: [],
        };
        await ctx.create("Proposal", proposalId, toContent(content));
        return { proposal_state: state };
      },
    };
  },
};

export const approveProposal: OpDef = {
  action: "approve",
  isolation: "SERIALIZABLE",
  effect: "governance",
  prepare(raw) {
    const o = new Obj(raw, "payload");
    const approvalId = o.uuid("approval_id");
    const proposalId = o.uuid("proposal_id");
    const proposalRevision = o.int("proposal_revision", 1);
    const patchRevision = o.int("patch_revision", 1);
    const digest = o.str("patch_digest");
    const selected = o
      .arr("selected_operation_ids")
      .map((x) => new Obj({ v: x }, "selected").uuid("v"));
    const targetRevisions = o.arr("target_revisions").map((t, i) => {
      const r = new Obj(t, `payload.target_revisions[${String(i)}]`);
      const parsed: ReliedTarget = {
        kind: r.str("kind") as RecordKind,
        id: r.uuid("id"),
        revision: r.has("revision") ? r.int("revision", 1) : null,
      };
      r.done();
      return parsed;
    });
    o.done();
    return {
      writes: [
        { kind: "Approval", id: approvalId, mode: "create" },
        { kind: "Proposal", id: proposalId, mode: "update" },
      ],
      resourceId: proposalId,
      async facts(ctx) {
        const { p } = await loadProposal(ctx, proposalId);
        return { generated_by: p.generated_by.id };
      },
      async run(ctx) {
        const { row, p } = await loadProposal(ctx, proposalId);
        if (p.state !== "SUBMITTED" && p.state !== "NEEDS_REVIEW") {
          throw reject("PAYLOAD_INVALID", `a ${p.state} proposal cannot be approved`);
        }
        if (row.revision !== proposalRevision) {
          throw conflict("STALE_PRECONDITION", [
            { kind: "Proposal", id: proposalId, revision: row.revision },
          ]);
        }
        if (p.patch_revision !== patchRevision || p.patch_digest !== digest) {
          throw reject("PAYLOAD_INVALID", "approval does not match the patch revision/digest");
        }
        checkSelection(p, selected);
        if (digestOf(targetRevisions) !== digestOf(p.relied_targets)) {
          throw reject("PAYLOAD_INVALID", "target_revisions must list every relied-on target");
        }
        const now = await currentRevisionsOf(ctx, targetRevisions);
        if (now.some((c, i) => c.revision !== targetRevisions[i]?.revision)) {
          throw conflict("STALE_PRECONDITION", now);
        }
        await ctx.create("Approval", approvalId, {
          proposal_id: proposalId,
          patch_revision: patchRevision,
          patch_digest: digest,
          selected_operation_ids: selected,
          target_revisions: targetRevisions,
          authorized_by: ctx.env.actor.id,
          authorized_at: ctx.now,
        });
        await ctx.revise(
          "Proposal",
          proposalId,
          row.revision,
          toContent({ ...p, state: "APPROVED" }),
        );
        return { proposal_state: "APPROVED" };
      },
    };
  },
};

export const rejectProposal: OpDef = {
  action: "approve",
  isolation: "SERIALIZABLE",
  effect: "governance",
  prepare(raw) {
    const o = new Obj(raw, "payload");
    const proposalId = o.uuid("proposal_id");
    const proposalRevision = o.int("proposal_revision", 1);
    const reason = o.str("reason");
    o.done();
    return {
      writes: [{ kind: "Proposal", id: proposalId, mode: "update" }],
      resourceId: proposalId,
      async facts(ctx) {
        const { p } = await loadProposal(ctx, proposalId);
        return { generated_by: p.generated_by.id };
      },
      async run(ctx) {
        const { row, p } = await loadProposal(ctx, proposalId);
        if (!OPEN_STATES.includes(p.state)) {
          throw reject("PAYLOAD_INVALID", `a ${p.state} proposal cannot be rejected`);
        }
        if (row.revision !== proposalRevision) {
          throw conflict("STALE_PRECONDITION", [
            { kind: "Proposal", id: proposalId, revision: row.revision },
          ]);
        }
        await ctx.revise(
          "Proposal",
          proposalId,
          row.revision,
          toContent({ ...p, state: "REJECTED", reject_reason: reason }),
        );
        return { proposal_state: "REJECTED" };
      },
    };
  },
};

type Authority =
  | { kind: "Manual"; approval_id: Uuid }
  | { kind: "Auto"; policy_id: Uuid; policy_revision: number };

interface Counter {
  used: number;
  max: number;
}

/**
 * Grant budget counters (Q4). ApplyProposal consumes operations_applied and commits in its
 * own transaction; request/token/cost counters are declared here but consumed by the job
 * runner, deferred to Phase 2.
 */
interface GrantBudget {
  operations_applied: Counter;
  commits: Counter;
}

const isCount = (n: unknown): n is number => Number.isSafeInteger(n) && (n as number) >= 0;

/** Fail closed (AI-17): a counter that is not a well-formed {used, max} counts as exhausted. */
function wouldExceed(counter: Counter | undefined, add: number): boolean {
  return (
    !counter || !isCount(counter.used) || !isCount(counter.max) || counter.used + add > counter.max
  );
}

interface Grant {
  granted_agent: Uuid;
  allowed_operations: string[];
  revision: number;
  expires_at: string | null;
  revoked_at: string | null;
  budget: GrantBudget;
}

/** Q4: consume the counters ApplyProposal can measure, inside the applying transaction. */
async function consumeGrant(ctx: OpCtx, jobId: Uuid, operations: number): Promise<void> {
  const job = await ctx.require("Job", jobId);
  const grant = job.content["grant"] as Grant;
  const { operations_applied: ops, commits } = grant.budget;
  // grant.revision is unchanged: consumption is not a new grant, so grant_ref stays valid.
  await ctx.revise("Job", jobId, job.revision, {
    ...job.content,
    grant: {
      ...grant,
      budget: {
        ...grant.budget,
        operations_applied: { ...ops, used: ops.used + operations },
        commits: { ...commits, used: commits.used + 1 },
      },
    },
  });
}

/** INV-16/AI-17: everything below is re-read inside the applying transaction. */
async function autoChecks(
  ctx: OpCtx,
  p: ProposalContent,
  selected: OperationEnvelope[],
  authority: Extract<Authority, { kind: "Auto" }>,
): Promise<HandoffReasonCode[]> {
  const codes = new Set<HandoffReasonCode>();
  const nowMs = ctx.deps.now().getTime();
  const expired = (iso: unknown): boolean => typeof iso === "string" && Date.parse(iso) <= nowMs;
  try {
    const policyRow = await ctx.current("AutoPolicy", authority.policy_id);
    if (!policyRow) {
      codes.add("POLICY_DENIED");
    } else {
      const policy = policyRow.content as {
        allowed_operations: string[];
        protected: string[];
        limits: { max_cards_per_batch: number; max_ops_per_commit: number };
        scope: { board_id: Uuid; frame_ids: Uuid[] };
        expires_at: string | null;
        revoked_at: string | null;
      };
      if (policyRow.revision !== authority.policy_revision) codes.add("POLICY_REVISION_CHANGED");
      if (policy.revoked_at) codes.add("POLICY_DENIED");
      if (expired(policy.expires_at)) codes.add("POLICY_EXPIRED");
      if (selected.some((op) => !policy.allowed_operations.includes(op.name)))
        codes.add("POLICY_DENIED");
      if (selected.length > policy.limits.max_ops_per_commit) codes.add("LIMIT_EXCEEDED");
      if (
        selected.filter((op) => op.name === "CreateCard").length > policy.limits.max_cards_per_batch
      ) {
        codes.add("LIMIT_EXCEEDED");
      }
      for (const op of selected) {
        const prepared = ctx.deps.lookup(op.name).prepare(op.payload);
        if (prepared.writes.some((w) => w.mode !== "rely" && policy.protected.includes(w.kind))) {
          codes.add("PROTECTED_TARGET");
        }
        if (op.name === "CreateCard") {
          // Placement comes from the prepared operation, not the raw payload. An absent
          // or null frame, or an empty frame_ids list, authorizes no placement.
          const board = prepared.writes.find((w) => w.kind === "Board" && w.mode === "rely")?.id;
          const frame = prepared.writes.find((w) => w.kind === "Frame" && w.mode === "rely")?.id;
          if (
            board !== policy.scope.board_id ||
            !frame ||
            !policy.scope.frame_ids.includes(frame)
          ) {
            codes.add("POLICY_DENIED");
          }
        }
      }
    }

    const job = p.job_id ? await ctx.current("Job", p.job_id) : null;
    const grant = (job?.content["grant"] ?? null) as Grant | null;
    const claim = ctx.env.authz_context.grant_ref;
    if (!job || !grant || !claim || claim.job_id !== job.id) {
      codes.add("GRANT_MISSING");
    } else if (
      grant.granted_agent !== ctx.env.actor.id ||
      p.generated_by.id !== ctx.env.actor.id ||
      ctx.env.actor.job_id !== job.id
    ) {
      codes.add("GRANT_MISSING");
    } else {
      if (claim.revision !== grant.revision) codes.add("GRANT_REVISION_CHANGED");
      if (grant.revoked_at) codes.add("GRANT_REVOKED");
      if (expired(grant.expires_at)) codes.add("GRANT_EXPIRED");
      const budget = grant.budget as Partial<GrantBudget> | undefined;
      if (
        wouldExceed(budget?.operations_applied, selected.length) ||
        wouldExceed(budget?.commits, 1)
      ) {
        codes.add("GRANT_EXHAUSTED");
      }
      if (selected.some((op) => !grant.allowed_operations.includes(op.name)))
        codes.add("POLICY_DENIED");
      const lease = job.content["lease"] as {
        worker_id: string;
        fencing_token: number;
        expires_at: string;
      } | null;
      const claimed = ctx.env.lease;
      if (
        !lease ||
        !claimed ||
        lease.worker_id !== claimed.worker_id ||
        lease.fencing_token !== claimed.fencing_token ||
        expired(lease.expires_at)
      ) {
        codes.add("LEASE_STALE");
      }
    }

    if (!(await ctx.tx.isMember(ctx.env.workspace_id, ctx.env.on_behalf_of, "human"))) {
      codes.add("PERMISSION_REVOKED");
    }
    const authz = ctx.authz;
    if (!authz || authz.threw || authz.errors.length > 0) codes.add("POLICY_EVALUATION_ERROR");
    else if (authz.decision === "deny") codes.add("POLICY_DENIED");
    if (p.validation_report.results.some((r) => r.severity === "warning"))
      codes.add("STRUCTURAL_WARNING");
  } catch {
    codes.add("CHECK_ERROR");
  }
  return HANDOFF_REASON_CODES.filter((c) => codes.has(c));
}

async function checkManual(
  ctx: OpCtx,
  p: ProposalContent,
  row: RecordRow,
  authority: Extract<Authority, { kind: "Manual" }>,
  selected: Uuid[],
) {
  if (ctx.env.actor.kind !== "human") {
    throw reject("AUTHORIZATION_DENIED", "Manual apply is human-only");
  }
  if (!(await ctx.tx.isMember(ctx.env.workspace_id, ctx.env.on_behalf_of, "human"))) {
    throw reject("NOT_VISIBLE", "on_behalf_of is not a human member of the workspace");
  }
  const authz = ctx.authz;
  if (!authz || authz.threw || authz.errors.length > 0) {
    throw reject("AUTHORIZATION_ERROR", "policy evaluation failed; nothing was granted (INV-26)");
  }
  if (authz.decision !== "allow") throw reject("AUTHORIZATION_DENIED", "policy denied the apply");
  if (p.state !== "APPROVED" && p.state !== "PARTIALLY_APPLIED") {
    throw reject("PAYLOAD_INVALID", `a ${p.state} proposal has no approval to apply`);
  }
  const approval = await ctx.require("Approval", authority.approval_id);
  const a = approval.content as {
    proposal_id: Uuid;
    patch_digest: string;
    selected_operation_ids: Uuid[];
    target_revisions: ReliedTarget[];
  };
  const current = [{ kind: "Proposal" as const, id: row.id, revision: row.revision }];
  if (a.proposal_id !== row.id || a.patch_digest !== p.patch_digest) {
    throw conflict("APPROVAL_INVALID", current);
  }
  if (selected.some((id) => !a.selected_operation_ids.includes(id))) {
    throw conflict("APPROVAL_INVALID", current);
  }
  const now = await currentRevisionsOf(ctx, a.target_revisions);
  if (now.some((c, i) => c.revision !== a.target_revisions[i]?.revision)) {
    throw conflict("APPROVAL_INVALID", now);
  }
}

export const applyProposal: OpDef = {
  action: "apply",
  isolation: "SERIALIZABLE",
  effect: "active_graph",
  prepare(raw) {
    const o = new Obj(raw, "payload");
    const proposalId = o.uuid("proposal_id");
    const proposalRevision = o.int("proposal_revision", 1);
    const patchRevision = o.int("patch_revision", 1);
    const digest = o.str("patch_digest");
    const selected = o
      .arr("selected_operation_ids")
      .map((x) => new Obj({ v: x }, "selected").uuid("v"));
    const a = o.obj("authority");
    const authority: Authority =
      a.oneOf("kind", ["Manual", "Auto"] as const) === "Manual"
        ? { kind: "Manual", approval_id: a.uuid("approval_id") }
        : {
            kind: "Auto",
            policy_id: a.uuid("policy_id"),
            policy_revision: a.int("policy_revision", 1),
          };
    a.done();
    o.done();
    return {
      writes: [{ kind: "Proposal", id: proposalId, mode: "update" }],
      resourceId: proposalId,
      handlesAuthz: true,
      async facts(ctx) {
        const { p } = await loadProposal(ctx, proposalId);
        return { authority_kind: authority.kind, generated_by: p.generated_by.id };
      },
      async run(ctx) {
        const { row, p } = await loadProposal(ctx, proposalId);
        if (row.revision !== proposalRevision) {
          throw conflict("STALE_PRECONDITION", [
            { kind: "Proposal", id: proposalId, revision: row.revision },
          ]);
        }
        if (p.patch_revision !== patchRevision || p.patch_digest !== digest) {
          throw reject("PAYLOAD_INVALID", "apply does not match the patch revision/digest");
        }
        checkSelection(p, selected);
        const ops = p.operations.filter((op) => selected.includes(op.operation_id));

        if (authority.kind === "Manual") {
          await checkManual(ctx, p, row, authority, selected);
        } else {
          if (ctx.env.actor.kind !== "agent") {
            throw reject("AUTHORIZATION_DENIED", "Auto authority is for agent principals");
          }
          if (p.state !== "SUBMITTED") {
            throw reject(
              "PAYLOAD_INVALID",
              `Auto applies SUBMITTED proposals only; a ${p.state} proposal needs a new human approval`,
            );
          }
          const codes = await autoChecks(ctx, p, ops, authority);
          if (codes.length > 0) {
            // Governance-only handoff: NEEDS_REVIEW, zero graph writes (AI-17, T12).
            await ctx.revise(
              "Proposal",
              proposalId,
              row.revision,
              toContent({ ...p, state: "NEEDS_REVIEW", reason_codes: codes }),
            );
            return { effect: "governance", proposal_state: "NEEDS_REVIEW", reason_codes: codes };
          }
        }

        const order = topoOrder(selected, new Map(depMap(p)));
        if (!order) throw reject("PAYLOAD_INVALID", "dependency graph has a cycle");
        const children: ChildRecord[] = [];
        for (const [index, id] of order.entries()) {
          const childEnv = ops.find((op) => op.operation_id === id);
          if (!childEnv) throw reject("PAYLOAD_INVALID", `operation ${id} is not in the patch`);
          if (
            !PROPOSAL_CHILD_OPERATIONS.includes(childEnv.name) ||
            childEnv.actor.id !== p.generated_by.id
          ) {
            throw reject(
              "PAYLOAD_INVALID",
              `operation ${id} is not an allowed child of this proposal`,
            );
          }
          const childCtx = makeCtx(ctx.tx, childEnv, ctx.deps);
          const prepared = ctx.deps.lookup(childEnv.name).prepare(childEnv.payload);
          await checkTargets(ctx.tx, childEnv, prepared.writes);
          await prepared.run(childCtx);
          ctx.deps.hooks.afterChild?.(index);
          children.push({ env: childEnv, results: childCtx.results });
        }
        if (authority.kind === "Auto" && p.job_id) await consumeGrant(ctx, p.job_id, order.length);
        const applied = [...p.applied_operation_ids, ...order];
        const state: ProposalState =
          applied.length === p.operations.length ? "APPLIED" : "PARTIALLY_APPLIED";
        await ctx.revise(
          "Proposal",
          proposalId,
          row.revision,
          toContent({ ...p, state, applied_operation_ids: applied }),
        );
        const result: RunResult = {
          proposal_state: state,
          authority_ref: authority,
          children,
        };
        return result;
      },
    };
  },
};
