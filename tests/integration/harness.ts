import { CedarAuthorizationEvaluator } from "@cboard/authorization";
import {
  RECORD_KINDS,
  newId,
  type AuthorizationEvaluator,
  type CedarAction,
  type OperationName,
  type Receipt,
  type RecordKind,
  type Uuid,
} from "@cboard/contracts";
import { OperationService, chunkDigest, type Hooks } from "@cboard/operation-service";
import { Db, KINDS } from "@cboard/postgres";
import pg from "pg";

// Shared with the browser fixtures, which drop their databases the same way.
export { dropDatabaseAfterClose } from "@cboard/postgres";

const ACTIONS: Record<OperationName, CedarAction> = {
  AddSource: "apply",
  CreateExcerpt: "apply",
  CreateClaim: "apply",
  ReviseClaim: "apply",
  CreateEvidenceRelationship: "apply",
  RecordReview: "review",
  AssessRelationship: "review",
  CreateCard: "apply",
  MoveCard: "apply",
  SubmitProposal: "propose",
  ApproveProposal: "approve",
  RejectProposal: "approve",
  CreateBoard: "apply",
  CreateFrame: "apply",
  AppendStrokeChunk: "apply",
  SealStroke: "apply",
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

/** Owner and runtime connection strings; the global-setup database unless overridden. */
export interface DatabaseUrls {
  owner: string;
  runtime: string;
}

/**
 * Contract fixtures load only migration 006 into a scratch schema, while the read predicate also joins
 * the publish-gate table of migration 021. Create it (owner connection with the schema on its path),
 * then mark the nodes an anonymous reader may see.
 */
export async function createNodePublic(owner: pg.Pool): Promise<void> {
  await owner.query(
    "CREATE TABLE graph_node_public(project_id uuid NOT NULL, node_id uuid NOT NULL, set_by_kind text NOT NULL DEFAULT 'human', set_by uuid NOT NULL DEFAULT gen_random_uuid(), set_at timestamptz NOT NULL DEFAULT now(), graph_revision bigint NOT NULL DEFAULT 0, PRIMARY KEY(project_id,node_id))",
  );
  await owner.query("GRANT SELECT ON graph_node_public TO cboard_runtime");
}
export async function markNodesPublic(
  owner: pg.Pool | pg.PoolClient,
  project: string,
  nodes: string[],
): Promise<void> {
  await owner.query(
    "INSERT INTO graph_node_public(project_id,node_id) SELECT $1,unnest($2::uuid[])",
    [project, nodes],
  );
}

/** The migration 021 backfill: every head node of a public project that is neither repo-derived nor project context. */
export async function markVisibleNodesPublic(owner: pg.Pool | pg.PoolClient): Promise<void> {
  await owner.query(`INSERT INTO graph_node_public(project_id, node_id, set_by_kind, set_by)
    SELECT g.project_id, g.id, 'human', p.owner_id
    FROM graph_nodes g JOIN graph_node_heads h USING (project_id, id, revision)
    JOIN graph_node_types t USING (type) JOIN projects p ON p.id = g.project_id
    WHERE p.visibility = 'public' AND t.layer <> 'project_context'
    AND NOT EXISTS (SELECT 1 FROM graph_node_provenance pr
      WHERE (pr.project_id, pr.id, pr.revision) = (g.project_id, g.id, g.revision)
      AND pr.locator->>'kind' = 'repo')`);
}

export function setupUrls(): DatabaseUrls {
  return { owner: required("CBOARD_PG_OWNER_URL"), runtime: required("CBOARD_PG_RUNTIME_URL") };
}

/** One workspace with trusted membership fixtures written as the migration owner. */
export class World {
  readonly workspace = newId();
  readonly owner: pg.Pool;
  readonly runtimePool: pg.Pool;
  readonly db: Db;
  /** Trusted fixture/read access as the migration owner; closed with `owner`. */
  private readonly ownerDb: Db;
  readonly human: Actor;
  readonly agent: Actor;
  private service: OperationService;

  private constructor(
    private evaluator: AuthorizationEvaluator,
    private hooks: Hooks,
    urls: DatabaseUrls,
  ) {
    this.owner = new pg.Pool({ connectionString: urls.owner, max: 2 });
    this.runtimePool = new pg.Pool({ connectionString: urls.runtime, max: 12 });
    this.db = new Db(this.runtimePool);
    this.ownerDb = new Db(this.owner);
    this.human = { kind: "human", id: newId(), job_id: null };
    this.agent = { kind: "agent", id: newId(), job_id: newId() };
    this.service = this.makeService();
  }

  static async create(
    evaluator: AuthorizationEvaluator = new CedarAuthorizationEvaluator(),
    hooks: Hooks = {},
    urls: DatabaseUrls = setupUrls(),
  ): Promise<World> {
    const world = new World(evaluator, hooks, urls);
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
    const principal = { kind: "human" as const, id: this.human.id };
    await this.ownerDb.tx("READ COMMITTED", async (tx) => {
      const sequence = await tx.allocateSequence(this.workspace);
      await tx.insertCommit(
        {
          id: commitId,
          workspace_id: this.workspace,
          operation_ids: [operationId],
          actor: principal,
          on_behalf_of: this.human.id,
          job_id: null,
          authority_ref: null,
          effect: "governance",
        },
        sequence,
      );
      await tx.insertOperation({
        operation_id: operationId,
        workspace_id: this.workspace,
        actor_id: this.human.id,
        idempotency_key: null,
        request_digest: null,
        name: "Fixture",
        outcome: "ACCEPTED",
        receipt: {},
        commit_id: commitId,
        parent_operation_id: null,
        envelope: {},
      });
      await tx.insertRevision({
        workspace_id: this.workspace,
        kind,
        id,
        revision,
        content,
        created_by: principal,
        created_operation_id: operationId,
      });
      if (revision === 1) await tx.insertHead(this.workspace, kind, id, 1);
      else if (!(await tx.advanceHead(this.workspace, kind, id, revision - 1))) {
        throw new Error(`fixture ${kind} ${id} is not at revision ${String(revision - 1)}`);
      }
    });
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
      budget: {
        operations_applied: { used: 0, max: 100 },
        commits: { used: 0, max: 100 },
        requests: { used: 0, max: 100 },
        tokens: { used: 0, max: 100000 },
      },
      ...overrides.grant,
    };
    const content = {
      question: "fixture question",
      scope: { workspace_id: this.workspace },
      budget: {},
      deadline: null,
      subquestions: [],
      stopping_rule: "fixture",
      context_policy: "snapshot",
      status: "running",
      grant,
      lease,
    };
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

  /** Stored versions (every revision row) of one kind, or of all record kinds. */
  revisions(kind?: RecordKind): Promise<number> {
    const kinds = kind ? [kind] : RECORD_KINDS.filter((k) => KINDS[k] !== null);
    return this.ownerDb.tx("READ COMMITTED", (tx) => tx.countVersions(this.workspace, kinds));
  }

  /** Graph-affecting revisions: everything except proposals, approvals and presentation. */
  graphRevisions(): Promise<number> {
    const kinds: RecordKind[] = [
      "Source",
      "SourceSnapshot",
      "Excerpt",
      "Claim",
      "ClaimRevision",
      "EvidenceRelationship",
      "Review",
    ];
    return this.ownerDb.tx("READ COMMITTED", (tx) => tx.countVersions(this.workspace, kinds));
  }

  async head(
    kind: RecordKind,
    id: Uuid,
  ): Promise<{ revision: number; content: Record<string, unknown> }> {
    const row = await this.ownerDb.tx("READ COMMITTED", (tx) =>
      tx.current(this.workspace, kind, id),
    );
    if (!row) throw new Error(`no ${kind} ${id}`);
    return row;
  }

  async revision(kind: RecordKind, id: Uuid, revision: number): Promise<Record<string, unknown>> {
    const row = await this.ownerDb.tx("READ COMMITTED", (tx) =>
      tx.revision(this.workspace, kind, id, revision),
    );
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

  async seedBoard(): Promise<Uuid> {
    const boardId = newId();
    await this.ok(
      this.envelope(
        "CreateBoard",
        { board_id: boardId, title: "board" },
        { targets: [creating(boardId, "Board")] },
      ),
    );
    return boardId;
  }

  async seedFrame(boardId: Uuid): Promise<Uuid> {
    const frameId = newId();
    await this.ok(
      this.envelope(
        "CreateFrame",
        {
          frame_id: frameId,
          board_id: boardId,
          title: "frame",
          bounds: { x: 0, y: 0, width: 100, height: 100 },
        },
        { targets: [creating(frameId, "Frame"), mutating(boardId, "Board", 1)] },
      ),
    );
    return frameId;
  }

  /** CreateCard following `claimId`; `frame` is omitted from the payload when undefined. */
  cardEnvelope(boardId: Uuid, claimId: Uuid, frame?: Uuid | null, actor: Actor = this.human) {
    const cardId = newId();
    return {
      cardId,
      envelope: this.envelope(
        "CreateCard",
        {
          card_id: cardId,
          board_id: boardId,
          ...(frame === undefined ? {} : { frame_id: frame }),
          view_of: { kind: "Claim", id: claimId, mode: "follow" },
          position: { x: 0, y: 0 },
          size: { width: 10, height: 10 },
        },
        {
          actor,
          targets: [
            creating(cardId, "Card"),
            mutating(boardId, "Board", 1),
            ...(frame ? [mutating(frame, "Frame", 1)] : []),
          ],
        },
      ),
    };
  }

  async seedCard(boardId: Uuid, frame?: Uuid | null): Promise<Uuid> {
    const claim = this.claimEnvelope("card target");
    await this.ok(claim.envelope);
    const card = this.cardEnvelope(boardId, claim.claimId, frame);
    await this.ok(card.envelope);
    return card.cardId;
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
