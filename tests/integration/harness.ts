import { CedarAuthorizationEvaluator } from "@cboard/authorization";
import {
  newId,
  type AuthorizationEvaluator,
  type CedarAction,
  type OperationName,
  type Receipt,
  type RecordKind,
  type Uuid,
} from "@cboard/contracts";
import { OperationService, chunkDigest, type Hooks } from "@cboard/operation-service";
import { Db } from "@cboard/postgres";
import pg from "pg";

const ACTIONS: Record<OperationName, CedarAction> = {
  AddSource: "apply",
  CreateExcerpt: "apply",
  CreateClaim: "apply",
  ReviseClaim: "apply",
  CreateEvidenceRelationship: "apply",
  RecordReview: "review",
  CreateCard: "apply",
  MoveCard: "apply",
  SubmitProposal: "propose",
  ApproveProposal: "approve",
  RejectProposal: "approve",
  CreateBoard: "apply",
  CreateFrame: "apply",
  AppendStrokeChunk: "apply",
  ApplyProposal: "apply",
};

export interface Actor {
  kind: "human" | "agent";
  id: Uuid;
  job_id: Uuid | null;
}

export interface Target {
  kind: RecordKind;
  id: Uuid;
  expected_revision: number | null;
}

export interface EnvelopeOptions {
  actor?: Actor;
  targets?: Target[];
  key?: string;
  lease?: { worker_id: string; fencing_token: number } | null;
  grant_ref?: { job_id: Uuid; revision: number } | null;
  workspace_id?: Uuid;
}

export type Envelope = ReturnType<World["envelope"]>;

export const mutating = (id: Uuid, kind: RecordKind, revision: number): Target => ({
  kind,
  id,
  expected_revision: revision,
});
export const creating = (id: Uuid, kind: RecordKind): Target => ({
  kind,
  id,
  expected_revision: null,
});

function required(name: string): string {
  const value = process.env[name];
  if (!value) throw new Error(`${name} is not set; global setup did not run`);
  return value;
}

/** One workspace with trusted membership fixtures written as the migration owner. */
export class World {
  readonly workspace = newId();
  readonly owner = new pg.Pool({ connectionString: required("CBOARD_PG_OWNER_URL"), max: 2 });
  readonly runtimePool = new pg.Pool({
    connectionString: required("CBOARD_PG_RUNTIME_URL"),
    max: 12,
  });
  readonly db = new Db(this.runtimePool);
  readonly human: Actor;
  readonly agent: Actor;
  private service: OperationService;

  private constructor(
    private evaluator: AuthorizationEvaluator,
    private hooks: Hooks,
  ) {
    this.human = { kind: "human", id: newId(), job_id: null };
    this.agent = { kind: "agent", id: newId(), job_id: newId() };
    this.service = this.makeService();
  }

  static async create(
    evaluator: AuthorizationEvaluator = new CedarAuthorizationEvaluator(),
    hooks: Hooks = {},
  ): Promise<World> {
    const world = new World(evaluator, hooks);
    await world.addMember(world.human);
    await world.addMember(world.agent);
    return world;
  }

  private makeService(): OperationService {
    return new OperationService({ db: this.db, evaluator: this.evaluator, hooks: this.hooks });
  }

  useEvaluator(evaluator: AuthorizationEvaluator): void {
    this.evaluator = evaluator;
    this.service = this.makeService();
  }

  useHooks(hooks: Hooks): void {
    this.hooks = hooks;
    this.service = this.makeService();
  }

  async close(): Promise<void> {
    await this.db.close();
    await this.owner.end();
  }

  async addMember(actor: Actor): Promise<void> {
    await this.owner.query(
      `INSERT INTO workspace_members (workspace_id, principal_id, kind) VALUES ($1, $2, $3)`,
      [this.workspace, actor.id, actor.kind],
    );
  }

  async removeMember(actor: Actor): Promise<void> {
    await this.owner.query(
      `UPDATE workspace_members SET removed_at = now() WHERE workspace_id = $1 AND principal_id = $2`,
      [this.workspace, actor.id],
    );
  }

  newHuman(): Promise<Actor> {
    const actor: Actor = { kind: "human", id: newId(), job_id: null };
    return this.addMember(actor).then(() => actor);
  }

  envelope(name: OperationName, payload: unknown, options: EnvelopeOptions = {}) {
    const actor = options.actor ?? this.human;
    return {
      operation_id: newId(),
      workspace_id: options.workspace_id ?? this.workspace,
      name,
      actor,
      on_behalf_of: this.human.id,
      authz_context: {
        action: ACTIONS[name],
        policy_ref: null,
        approval_id: null,
        grant_ref: options.grant_ref ?? null,
      },
      targets: options.targets ?? [],
      causation: { job_id: actor.job_id, operation_id: null },
      idempotency_key: options.key ?? `key-${newId()}`,
      lease: options.lease ?? null,
      payload,
    };
  }

  call(envelope: unknown): Promise<Receipt> {
    return this.service.submit(envelope);
  }

  async ok(envelope: unknown): Promise<Extract<Receipt, { outcome: "ACCEPTED" }>> {
    const receipt = await this.call(envelope);
    if (receipt.outcome !== "ACCEPTED") {
      throw new Error(`expected ACCEPTED, got ${JSON.stringify(receipt)}`);
    }
    return receipt;
  }

  // --- fixtures written as the migration owner (trusted setup, not an ingress) ---

  /** Inserts or revises a record directly; used only for Job/AutoPolicy fixtures. */
  async seedRecord(
    kind: RecordKind,
    id: Uuid,
    content: Record<string, unknown>,
    revision = 1,
  ): Promise<void> {
    const operationId = newId();
    const commitId = newId();
    const sequence = await this.owner.query<{ s: string }>(
      `INSERT INTO workspace_sequences (workspace_id, last_sequence) VALUES ($1, 1)
       ON CONFLICT (workspace_id) DO UPDATE SET last_sequence = workspace_sequences.last_sequence + 1
       RETURNING last_sequence::text AS s`,
      [this.workspace],
    );
    const client = await this.owner.connect();
    try {
      await client.query("BEGIN");
      await client.query(
        `INSERT INTO commits (id, workspace_id, sequence, operation_ids, actor, on_behalf_of, effect)
         VALUES ($1, $2, $3, $4, '{"kind":"human"}', $5, 'governance')`,
        [commitId, this.workspace, sequence.rows[0]?.s, [operationId], this.human.id],
      );
      await client.query(
        `INSERT INTO operations (operation_id, workspace_id, actor_id, name, outcome, receipt, commit_id, envelope)
         VALUES ($1, $2, $3, 'Fixture', 'ACCEPTED', '{}', $4, '{}')`,
        [operationId, this.workspace, this.human.id, commitId],
      );
      await client.query(
        `INSERT INTO record_revisions (workspace_id, kind, id, revision, content, created_by, created_operation_id)
         VALUES ($1, $2, $3, $4, $5, '{"kind":"human"}', $6)`,
        [this.workspace, kind, id, revision, content, operationId],
      );
      if (revision === 1) {
        await client.query(
          `INSERT INTO record_heads (workspace_id, kind, id, revision) VALUES ($1, $2, $3, 1)`,
          [this.workspace, kind, id],
        );
      } else {
        await client.query(`UPDATE record_heads SET revision = $1 WHERE kind = $2 AND id = $3`, [
          revision,
          kind,
          id,
        ]);
      }
      await client.query("COMMIT");
    } catch (error) {
      await client.query("ROLLBACK");
      throw error;
    } finally {
      client.release();
    }
  }

  async seedAutoPolicy(
    overrides: Record<string, unknown> = {},
  ): Promise<{ id: Uuid; content: Record<string, unknown> }> {
    const id = newId();
    const content = {
      granted_by: this.human.id,
      scope: { board_id: newId(), frame_ids: [] },
      allowed_operations: [
        "AddSource",
        "CreateExcerpt",
        "CreateClaim",
        "CreateEvidenceRelationship",
        "CreateCard",
      ],
      protected: [],
      limits: { max_cards_per_batch: 5, max_ops_per_commit: 20 },
      expires_at: null,
      revoked_at: null,
      ...overrides,
    };
    await this.seedRecord("AutoPolicy", id, content);
    return { id, content };
  }

  /** A Job carrying the grant and lease the agent presents as a worker. */
  async seedJob(
    overrides: { grant?: Record<string, unknown>; lease?: Record<string, unknown> } = {},
  ) {
    const lease = {
      worker_id: "worker-1",
      fencing_token: 7,
      expires_at: "2099-01-01T00:00:00Z",
      ...overrides.lease,
    };
    const grant = {
      issuer: this.human.id,
      initiating_user: this.human.id,
      granted_agent: this.agent.id,
      allowed_operations: [
        "AddSource",
        "CreateExcerpt",
        "CreateClaim",
        "CreateEvidenceRelationship",
        "CreateCard",
      ],
      revision: 1,
      expires_at: null,
      revoked_at: null,
      budget: { used: 0, max: 10 },
      ...overrides.grant,
    };
    const content = { status: "running", grant, lease };
    await this.seedRecord("Job", this.agent.job_id as Uuid, content);
    return { jobId: this.agent.job_id as Uuid, content, lease, grant };
  }

  async reviseFixture(
    kind: RecordKind,
    id: Uuid,
    revision: number,
    content: Record<string, unknown>,
  ) {
    await this.seedRecord(kind, id, content, revision);
  }

  // --- reads (owner pool, bypassing the service) ---

  async count(sql: string, params: unknown[] = []): Promise<number> {
    const result = await this.owner.query<{ n: string }>(sql, params);
    return Number(result.rows[0]?.n ?? 0);
  }

  commits(): Promise<number> {
    return this.count(`SELECT count(*) AS n FROM commits WHERE workspace_id = $1`, [
      this.workspace,
    ]);
  }

  outbox(): Promise<number> {
    return this.count(`SELECT count(*) AS n FROM outbox WHERE workspace_id = $1`, [this.workspace]);
  }

  revisions(kind?: RecordKind): Promise<number> {
    return this.count(
      `SELECT count(*) AS n FROM record_revisions WHERE workspace_id = $1 AND ($2::text IS NULL OR kind = $2)`,
      [this.workspace, kind ?? null],
    );
  }

  /** Graph-affecting revisions: everything except proposals, approvals and presentation. */
  graphRevisions(): Promise<number> {
    return this.count(
      `SELECT count(*) AS n FROM record_revisions
       WHERE workspace_id = $1 AND kind IN
         ('Source','SourceSnapshot','Excerpt','Claim','ClaimRevision','EvidenceRelationship','Review')`,
      [this.workspace],
    );
  }

  async head(
    kind: RecordKind,
    id: Uuid,
  ): Promise<{ revision: number; content: Record<string, unknown> }> {
    const result = await this.owner.query<{ revision: number; content: Record<string, unknown> }>(
      `SELECT r.revision, r.content FROM record_heads h
       JOIN record_revisions r ON r.kind = h.kind AND r.id = h.id AND r.revision = h.revision
       WHERE h.kind = $1 AND h.id = $2`,
      [kind, id],
    );
    const row = result.rows[0];
    if (!row) throw new Error(`no ${kind} ${id}`);
    return row;
  }

  async revision(kind: RecordKind, id: Uuid, revision: number): Promise<Record<string, unknown>> {
    const result = await this.owner.query<{ content: Record<string, unknown> }>(
      `SELECT content FROM record_revisions WHERE kind = $1 AND id = $2 AND revision = $3`,
      [kind, id, revision],
    );
    const row = result.rows[0];
    if (!row) throw new Error(`no ${kind} ${id} r${String(revision)}`);
    return row.content;
  }

  // --- builders for common scenarios ---

  async addSource(text: string, actor: Actor = this.human) {
    const sourceId = newId();
    const snapshotId = newId();
    const receipt = await this.ok(
      this.envelope(
        "AddSource",
        {
          source_id: sourceId,
          snapshot_id: snapshotId,
          source: {
            locator: { kind: "text", value: "fixture" },
            identifiers: {},
            rights: "test",
          },
          snapshot: {
            retrieved_at: "2026-10-26T00:00:00Z",
            parser_version: "p1",
            rights: "test",
            media_type: "text/plain",
            text,
          },
        },
        { actor, targets: [creating(snapshotId, "SourceSnapshot"), creating(sourceId, "Source")] },
      ),
    );
    return { sourceId, snapshotId, receipt };
  }

  excerptEnvelope(
    snapshotId: Uuid,
    quote: string,
    extra: { prefix?: string; suffix?: string } = {},
    actor: Actor = this.human,
  ) {
    const excerptId = newId();
    return {
      excerptId,
      envelope: this.envelope(
        "CreateExcerpt",
        { excerpt_id: excerptId, snapshot_id: snapshotId, exact_quote: quote, ...extra },
        { actor, targets: [creating(excerptId, "Excerpt")] },
      ),
    };
  }

  claimEnvelope(text: string, actor: Actor = this.human) {
    const claimId = newId();
    const revisionId = newId();
    return {
      claimId,
      revisionId,
      envelope: this.envelope(
        "CreateClaim",
        { claim_id: claimId, claim_revision_id: revisionId, text, scope: "all" },
        { actor, targets: [creating(claimId, "Claim"), creating(revisionId, "ClaimRevision")] },
      ),
    };
  }

  relationshipEnvelope(
    excerptId: Uuid,
    claimId: Uuid,
    claimRevision: number,
    actor: Actor = this.human,
  ) {
    const relationshipId = newId();
    return {
      relationshipId,
      envelope: this.envelope(
        "CreateEvidenceRelationship",
        {
          relationship_id: relationshipId,
          evidence_ref: { kind: "Excerpt", id: excerptId },
          claim_ref: { id: claimId, revision: claimRevision },
          type: "supports",
          explanation: "quote supports claim",
          extraction_method: { tag: "manual" },
        },
        {
          actor,
          targets: [
            creating(relationshipId, "EvidenceRelationship"),
            mutating(claimId, "Claim", claimRevision),
          ],
        },
      ),
    };
  }

  /** Source + excerpt + claim + n relationships created directly by the human. */
  async seedGraph(relationships = 1) {
    const { snapshotId } = await this.addSource("Aspirin reduces fever. Aspirin reduces pain.");
    const excerpt = this.excerptEnvelope(snapshotId, "Aspirin reduces fever");
    await this.ok(excerpt.envelope);
    const claim = this.claimEnvelope("Aspirin helps");
    await this.ok(claim.envelope);
    const relationshipIds: Uuid[] = [];
    for (let i = 0; i < relationships; i++) {
      const rel = this.relationshipEnvelope(excerpt.excerptId, claim.claimId, 1);
      await this.ok(rel.envelope);
      relationshipIds.push(rel.relationshipId);
    }
    return { snapshotId, excerptId: excerpt.excerptId, claimId: claim.claimId, relationshipIds };
  }

  proposalEnvelope(
    proposalId: Uuid,
    children: { envelope: ReturnType<World["envelope"]>; depends_on?: Uuid[] }[],
    options: {
      actor?: Actor;
      supersedes?: { id: Uuid; revision: number };
      relied?: { kind: RecordKind; id: Uuid; revision: number }[];
      key?: string;
    } = {},
  ) {
    const actor = options.actor ?? this.agent;
    const targets = [
      creating(proposalId, "Proposal"),
      ...(options.supersedes
        ? [mutating(options.supersedes.id, "Proposal", options.supersedes.revision)]
        : []),
    ];
    return this.envelope(
      "SubmitProposal",
      {
        proposal_id: proposalId,
        ...(options.supersedes ? { supersedes_proposal_id: options.supersedes.id } : {}),
        operations: children.map((c) => c.envelope),
        dependencies: children.map((c) => ({
          operation_id: c.envelope.operation_id,
          depends_on: c.depends_on ?? [],
        })),
        relied_targets: options.relied ?? [],
      },
      { actor, targets, ...(options.key ? { key: options.key } : {}) },
    );
  }

  /** Submits a one-claim proposal from the agent and returns its identifiers. */
  async submitClaimProposal(text = "Proposed claim", options: { actor?: Actor } = {}) {
    const actor = options.actor ?? this.agent;
    const proposalId = newId();
    const claim = this.claimEnvelope(text, actor);
    const receipt = await this.ok(
      this.proposalEnvelope(proposalId, [{ envelope: claim.envelope }], { actor }),
    );
    return { proposalId, claim, receipt, opId: claim.envelope.operation_id };
  }

  approveEnvelope(
    proposalId: Uuid,
    proposalRevision: number,
    proposal: { patch_digest: string; opIds: Uuid[] },
    approvalId: Uuid = newId(),
    targetRevisions: { kind: RecordKind; id: Uuid; revision: number }[] = [],
  ) {
    return {
      approvalId,
      envelope: this.envelope(
        "ApproveProposal",
        {
          approval_id: approvalId,
          proposal_id: proposalId,
          proposal_revision: proposalRevision,
          patch_revision: 1,
          patch_digest: proposal.patch_digest,
          selected_operation_ids: proposal.opIds,
          target_revisions: targetRevisions,
        },
        {
          targets: [
            creating(approvalId, "Approval"),
            mutating(proposalId, "Proposal", proposalRevision),
          ],
        },
      ),
    };
  }

  async digestOf(proposalId: Uuid): Promise<string> {
    const head = await this.head("Proposal", proposalId);
    return head.content["patch_digest"] as string;
  }

  manualApplyEnvelope(
    proposalId: Uuid,
    proposalRevision: number,
    digest: string,
    selected: Uuid[],
    approvalId: Uuid,
    actor: Actor = this.human,
  ) {
    return this.envelope(
      "ApplyProposal",
      {
        proposal_id: proposalId,
        proposal_revision: proposalRevision,
        patch_revision: 1,
        patch_digest: digest,
        selected_operation_ids: selected,
        authority: { kind: "Manual", approval_id: approvalId },
      },
      { actor, targets: [mutating(proposalId, "Proposal", proposalRevision)] },
    );
  }

  autoApplyEnvelope(
    proposalId: Uuid,
    proposalRevision: number,
    digest: string,
    selected: Uuid[],
    policy: { id: Uuid; revision: number },
    job: {
      jobId: Uuid;
      lease: { worker_id: string; fencing_token: number };
      grantRevision?: number;
    },
  ) {
    return this.envelope(
      "ApplyProposal",
      {
        proposal_id: proposalId,
        proposal_revision: proposalRevision,
        patch_revision: 1,
        patch_digest: digest,
        selected_operation_ids: selected,
        authority: { kind: "Auto", policy_id: policy.id, policy_revision: policy.revision },
      },
      {
        actor: this.agent,
        targets: [mutating(proposalId, "Proposal", proposalRevision)],
        lease: { worker_id: job.lease.worker_id, fencing_token: job.lease.fencing_token },
        grant_ref: { job_id: job.jobId, revision: job.grantRevision ?? 1 },
      },
    );
  }
}

export { chunkDigest };
