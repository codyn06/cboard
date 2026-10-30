import {
  newId,
  type AcceptedReceipt,
  type AuthorizationEvaluator,
  type CurrentRevision,
  type HumanSession,
  type OperationEnvelope,
  type OperationName,
  type Receipt,
  type Uuid,
} from "@cboard/contracts";
import {
  Db,
  SerializationRetryExhausted,
  UNIQUE_VIOLATION,
  pgCode,
  type OperationRow,
  type Tx,
} from "@cboard/postgres";
import { digestOf } from "./canonical.js";
import { checkTargets, makeCtx } from "./ctx.js";
import { operationIdOf, parseEnvelope } from "./envelope.js";
import { OpFailure, reject, type Failure } from "./errors.js";
import {
  appendStrokeChunk,
  createBoard,
  createCard,
  createFrame,
  moveCard,
  sealStroke,
} from "./ops/board.js";
import {
  addSource,
  addSourceAttested,
  assessRelationship,
  createClaim,
  createEvidenceRelationship,
  createExcerpt,
  recordReview,
  reviseClaim,
} from "./ops/knowledge.js";
import { applyProposal, approveProposal, rejectProposal, submitProposal } from "./ops/proposals.js";
import type { AuthzOutcome, Deps, Hooks, OpDef } from "./types.js";
import { Phase0StructuralValidator } from "./validator.js";

const REGISTRY: Record<OperationName, OpDef> = {
  AddSource: addSource,
  CreateExcerpt: createExcerpt,
  CreateClaim: createClaim,
  ReviseClaim: reviseClaim,
  CreateEvidenceRelationship: createEvidenceRelationship,
  RecordReview: recordReview,
  AssessRelationship: assessRelationship,
  CreateCard: createCard,
  MoveCard: moveCard,
  SubmitProposal: submitProposal,
  ApproveProposal: approveProposal,
  RejectProposal: rejectProposal,
  CreateBoard: createBoard,
  CreateFrame: createFrame,
  AppendStrokeChunk: appendStrokeChunk,
  SealStroke: sealStroke,
  ApplyProposal: applyProposal,
};

const lookup = (name: OperationName): OpDef => REGISTRY[name];

/** Thrown inside a transaction when the idempotency key already has a receipt. */
class Replay extends Error {
  constructor(readonly row: OperationRow) {
    super("idempotent replay");
  }
}

export interface ServiceOptions {
  db: Db;
  evaluator: AuthorizationEvaluator;
  hooks?: Hooks;
  now?: () => Date;
}

/** The only runtime semantic writer (AGENTS.md: all semantic writes go through here). */
export class OperationService {
  private readonly deps: Deps;

  constructor(options: ServiceOptions) {
    this.deps = {
      db: options.db,
      evaluator: options.evaluator,
      hooks: options.hooks ?? {},
      now: options.now ?? (() => new Date()),
      lookup,
      validator: new Phase0StructuralValidator((name, payload) => {
        lookup(name).prepare(payload);
      }),
    };
  }

  /**
   * Interactive human ingress: the envelope must be the session principal acting for
   * themselves. Rejected before any transaction so no idempotency key is consumed.
   */
  async submitAsHuman(raw: unknown, session: HumanSession): Promise<Receipt> {
    return this.submitHuman(raw, session, null);
  }

  /**
   * Trusted ingestion ingress, called only by the server-side ingestion service after it has
   * fetched and parsed. Same human-session checks and single pipeline (INV-16) as
   * submitAsHuman, but AddSource may carry server-attested snapshot fields (retrieval
   * locator, structure, parse issues, raw-bytes digest verified against the frozen ledger
   * bytes). Any other operation name is rejected. The HTTP API is typed against
   * submitAsHuman alone, so a public caller cannot reach this method.
   */
  async submitIngestedAsHuman(raw: unknown, session: HumanSession): Promise<Receipt> {
    return this.submitHuman(raw, session, addSourceAttested);
  }

  private async submitHuman(
    raw: unknown,
    session: HumanSession,
    override: OpDef | null,
  ): Promise<Receipt> {
    let env: OperationEnvelope;
    try {
      env = parseEnvelope(raw);
    } catch {
      return this.submit(raw);
    }
    if (
      env.actor.kind !== "human" ||
      env.actor.id !== session.principal_id ||
      env.actor.job_id !== null ||
      env.on_behalf_of !== session.principal_id
    ) {
      return rejection(
        env,
        reject("UNAUTHENTICATED", "envelope actor does not match the human session"),
      );
    }
    if (override !== null && env.name !== "AddSource") {
      return rejection(env, reject("ENVELOPE_INVALID", "ingestion submits AddSource only"));
    }
    return this.run(env, override ?? lookup(env.name));
  }

  async submit(raw: unknown): Promise<Receipt> {
    let env: OperationEnvelope;
    try {
      env = parseEnvelope(raw);
    } catch (error) {
      if (error instanceof OpFailure && error.failure.outcome === "REJECTED") {
        return { ...error.failure, operation_id: operationIdOf(raw) ?? newId() };
      }
      throw error;
    }
    return this.run(env, lookup(env.name));
  }

  private async run(env: OperationEnvelope, def: OpDef): Promise<Receipt> {
    if (env.authz_context.action !== def.action) {
      return rejection(
        env,
        reject("ENVELOPE_INVALID", `${env.name} is authorized as ${def.action}`),
      );
    }
    if (env.actor.kind === "agent" && env.actor.job_id === null) {
      return rejection(env, reject("ENVELOPE_INVALID", "agent writes require a job identity"));
    }
    const digest = digestOf({ ...env, operation_id: null, idempotency_key: null });

    try {
      return await this.deps.db.tx(def.isolation, (tx) => this.apply(tx, env, def, digest));
    } catch (error) {
      if (error instanceof Replay) return replay(error.row, env, digest);
      if (error instanceof OpFailure) return this.recordFailure(env, digest, error.failure);
      if (error instanceof SerializationRetryExhausted) {
        // Transient (Q2): no receipt is written, so an identical retry can still succeed.
        const current = await this.deps.db.tx("READ COMMITTED", (tx) => currentOf(tx, env));
        return {
          outcome: "CONFLICTED",
          operation_id: env.operation_id,
          reason_code: "SERIALIZATION_RETRY_EXHAUSTED",
          current_revisions: current,
        };
      }
      if (pgCode(error) === UNIQUE_VIOLATION) {
        const existing = await this.visibleOperation(env);
        if (existing) return replay(existing, env, digest);
        // Another unique key (e.g. a concurrent stroke chunk or record ID) lost a race.
        const current = await this.deps.db.tx("READ COMMITTED", (tx) => currentOf(tx, env));
        return this.recordFailure(env, digest, {
          outcome: "CONFLICTED",
          reason_code: "STALE_PRECONDITION",
          current_revisions: current,
        });
      }
      throw error;
    }
  }

  private async apply(
    tx: Tx,
    env: OperationEnvelope,
    def: OpDef,
    digest: string,
  ): Promise<Receipt> {
    // Barrier for tests: lets a revocation land before the commit-time rechecks (AI-17).
    await this.deps.hooks.beforeRecheck?.(env.name);

    const existing = await tx.findOperationByKey(
      env.workspace_id,
      env.actor.id,
      env.idempotency_key,
    );

    // Membership precedes any replay: a cached receipt is workspace data, so a principal
    // that lost access must learn nothing from it (AI-17), not even that the key was used.
    if (!(await tx.isMember(env.workspace_id, env.actor.id, env.actor.kind))) {
      throw reject("UNAUTHENTICATED", "actor is not a member of the workspace");
    }
    const prepared = def.prepare(env.payload);
    if (
      !prepared.handlesAuthz &&
      !(await tx.isMember(env.workspace_id, env.on_behalf_of, "human"))
    ) {
      throw reject("NOT_VISIBLE", "on_behalf_of is not a human member of the workspace");
    }
    if (existing) throw new Replay(existing);

    const ctx = makeCtx(tx, env, this.deps);
    // Facts feed authorization, so they must not enforce the client's precondition: a denied
    // caller gets AUTHORIZATION_DENIED, never a revision probe (checkTargets and run enforce it).
    const factsCtx: typeof ctx = {
      ...ctx,
      async require(kind, id) {
        const row = await ctx.current(kind, id);
        if (!row) throw reject("REFERENCE_MISSING", `${kind} ${id} does not exist`);
        return row;
      },
    };
    const facts = (await prepared.facts?.(factsCtx)) ?? {};
    const authz = this.evaluate(env, prepared.resourceId, facts);
    ctx.authz = authz;
    if (!prepared.handlesAuthz) {
      if (authz.threw || authz.errors.length > 0) {
        throw reject(
          "AUTHORIZATION_ERROR",
          "policy evaluation failed; nothing was granted (INV-26)",
        );
      }
      if (authz.decision !== "allow")
        throw reject("AUTHORIZATION_DENIED", "policy denied the action");
    }

    await checkTargets(tx, env, prepared.writes);
    const outcome = (await prepared.run(ctx)) ?? {};
    const effect = outcome.effect ?? def.effect;

    const children = outcome.children ?? [];
    const operationIds = [env.operation_id, ...children.map((c) => c.env.operation_id)];
    const sequence = await tx.allocateSequence(env.workspace_id);
    const commitId = newId();
    await tx.insertCommit(
      {
        id: commitId,
        workspace_id: env.workspace_id,
        operation_ids: operationIds,
        actor: { kind: env.actor.kind, id: env.actor.id },
        on_behalf_of: env.on_behalf_of,
        job_id: env.actor.job_id,
        authority_ref: outcome.authority_ref ?? null,
        effect,
      },
      sequence,
    );

    const results = [...ctx.results, ...children.flatMap((c) => c.results)];
    const receipt: AcceptedReceipt = {
      outcome: "ACCEPTED",
      operation_id: env.operation_id,
      commit_id: commitId,
      commit_sequence: sequence,
      effect,
      results,
      ...(outcome.proposal_state ? { proposal_state: outcome.proposal_state } : {}),
      ...(outcome.reason_codes ? { reason_codes: outcome.reason_codes } : {}),
      ...(outcome.assessment ? { assessment: outcome.assessment } : {}),
    };
    await tx.insertOperation(operationRow(env, digest, receipt, commitId, null));
    for (const child of children) {
      const childReceipt: AcceptedReceipt = {
        outcome: "ACCEPTED",
        operation_id: child.env.operation_id,
        commit_id: commitId,
        commit_sequence: sequence,
        effect: lookup(child.env.name).effect,
        results: child.results,
      };
      await tx.insertOperation({
        ...operationRow(child.env, null, childReceipt, commitId, env.operation_id),
        idempotency_key: null,
      });
    }
    await tx.insertOutbox({
      event_id: newId(),
      workspace_id: env.workspace_id,
      commit_id: commitId,
      commit_sequence: sequence,
      operation_ids: operationIds,
      effect,
      payload: {
        results,
        ...(outcome.proposal_state ? { proposal_state: outcome.proposal_state } : {}),
        ...(outcome.reason_codes ? { reason_codes: outcome.reason_codes } : {}),
      },
    });
    return receipt;
  }

  private evaluate(
    env: OperationEnvelope,
    resourceId: Uuid,
    facts: { authority_kind?: "Manual" | "Auto"; generated_by?: Uuid },
  ): AuthzOutcome {
    try {
      const answer = this.deps.evaluator.evaluate({
        principal: { kind: env.actor.kind, id: env.actor.id, workspace_id: env.workspace_id },
        action: env.authz_context.action,
        resource: { kind: env.name, id: resourceId, workspace_id: env.workspace_id },
        context: {
          on_behalf_of: env.on_behalf_of,
          ...(facts.authority_kind ? { authority_kind: facts.authority_kind } : {}),
          ...(facts.generated_by ? { generated_by: facts.generated_by } : {}),
        },
      });
      return { decision: answer.decision, errors: answer.errors, threw: false };
    } catch (error) {
      // A throwing evaluator is an error outcome, never an implicit allow (INV-26).
      return {
        decision: "deny",
        errors: [error instanceof Error ? error.message : "evaluator threw"],
        threw: true,
      };
    }
  }

  /**
   * Persists a deterministic REJECTED/CONFLICTED receipt (no commit, no outbox) so retries
   * replay it. Transient outcomes never reach here (TRANSIENT_REASON_CODES).
   */
  private async recordFailure(
    env: OperationEnvelope,
    digest: string,
    failure: Failure,
  ): Promise<Receipt> {
    const receipt: Receipt = { ...failure, operation_id: env.operation_id };
    try {
      await this.deps.db.tx("READ COMMITTED", async (tx) => {
        if (!(await tx.isMember(env.workspace_id, env.actor.id, env.actor.kind))) return;
        await tx.insertOperation(operationRow(env, digest, receipt, null, null));
      });
    } catch (error) {
      if (pgCode(error) !== UNIQUE_VIOLATION) throw error;
      const existing = await this.visibleOperation(env);
      if (existing) return replay(existing, env, digest);
    }
    return receipt;
  }

  /** The cached receipt for the key, only while the actor is still a workspace member. */
  private visibleOperation(env: OperationEnvelope): Promise<OperationRow | null> {
    return this.deps.db.tx("READ COMMITTED", async (tx) =>
      (await tx.isMember(env.workspace_id, env.actor.id, env.actor.kind))
        ? ((await tx.findOperationByKey(env.workspace_id, env.actor.id, env.idempotency_key)) ??
          null)
        : null,
    );
  }
}

function rejection(env: OperationEnvelope, failure: OpFailure): Receipt {
  return { ...failure.failure, operation_id: env.operation_id };
}

function replay(row: OperationRow, env: OperationEnvelope, digest: string): Receipt {
  if (row.request_digest !== digest) {
    return {
      outcome: "REJECTED",
      operation_id: env.operation_id,
      reason_code: "IDEMPOTENCY_KEY_REUSED",
      explanation: "this idempotency key was used for a different request",
    };
  }
  return row.receipt as unknown as Receipt;
}

/** Current revisions of the targets, revealed only to an actor who is a workspace member. */
async function currentOf(tx: Tx, env: OperationEnvelope): Promise<CurrentRevision[]> {
  if (!(await tx.isMember(env.workspace_id, env.actor.id, env.actor.kind))) return [];
  const out: CurrentRevision[] = [];
  for (const t of env.targets) {
    const row = await tx.current(env.workspace_id, t.kind, t.id);
    out.push({ kind: t.kind, id: t.id, revision: row?.revision ?? null });
  }
  return out;
}

function operationRow(
  env: OperationEnvelope,
  digest: string | null,
  receipt: Receipt,
  commitId: Uuid | null,
  parent: Uuid | null,
): OperationRow {
  return {
    operation_id: env.operation_id,
    workspace_id: env.workspace_id,
    actor_id: env.actor.id,
    idempotency_key: env.idempotency_key,
    request_digest: digest,
    name: env.name,
    outcome: receipt.outcome,
    receipt: receipt as unknown as Record<string, unknown>,
    commit_id: commitId,
    parent_operation_id: parent,
    envelope: env,
  };
}
