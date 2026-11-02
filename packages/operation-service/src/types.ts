import type {
  AssessmentOutcome,
  AuthorizationEvaluator,
  CedarAction,
  CommitEffect,
  HandoffReasonCode,
  OperationEnvelope,
  OperationName,
  ProposalState,
  RecordKind,
  StructuralValidator,
  Uuid,
} from "@cboard/contracts";
import type { Db, RecordRow, Tx } from "@cboard/postgres";

/** Test-only seams: fault injection and a barrier before commit-time rechecks. */
export interface Hooks {
  beforeRecheck?(name: OperationName): Promise<void>;
  afterChild?(index: number): void;
}

export interface Deps {
  db: Db;
  evaluator: AuthorizationEvaluator;
  hooks: Hooks;
  now: () => Date;
  lookup(name: OperationName): OpDef;
  validator: StructuralValidator;
}

export interface WriteResult {
  kind: RecordKind;
  id: Uuid;
  revision: number;
}

export interface AuthzOutcome {
  decision: "allow" | "deny";
  errors: string[];
  /** True when the evaluator threw; treated exactly like diagnostics errors (INV-26). */
  threw: boolean;
}

export interface OpCtx {
  tx: Tx;
  env: OperationEnvelope;
  deps: Deps;
  now: string;
  results: WriteResult[];
  authz: AuthzOutcome | null;
  current(kind: RecordKind, id: Uuid): Promise<RecordRow | null>;
  require(kind: RecordKind, id: Uuid): Promise<RecordRow>;
  create(kind: RecordKind, id: Uuid, content: Record<string, unknown>): Promise<void>;
  /** Appends revision expected+1; throws CONFLICTED when the head moved. */
  revise(
    kind: RecordKind,
    id: Uuid,
    expected: number,
    content: Record<string, unknown>,
  ): Promise<number>;
}

export interface Declared {
  kind: RecordKind;
  id: Uuid;
  /** create: must not exist; update: expected head required; rely: read-only head dependency. */
  mode: "create" | "update" | "rely";
}

export interface Facts {
  authority_kind?: "Manual" | "Auto";
  generated_by?: Uuid;
}

export interface ChildRecord {
  env: OperationEnvelope;
  results: WriteResult[];
}

export interface RunResult {
  effect?: CommitEffect;
  proposal_state?: ProposalState;
  reason_codes?: HandoffReasonCode[];
  assessment?: AssessmentOutcome;
  authority_ref?: unknown;
  children?: ChildRecord[];
}

export interface Prepared {
  writes: Declared[];
  resourceId: Uuid;
  /** Loaded before authorization; may reject (e.g. superseded) to report precisely. */
  facts?(ctx: OpCtx): Promise<Facts>;
  /** ApplyProposal inspects the authorization outcome itself to route Auto to Manual. */
  handlesAuthz?: boolean;
  run(ctx: OpCtx): Promise<RunResult | undefined>;
}

export interface OpDef {
  action: CedarAction;
  isolation: "READ COMMITTED" | "SERIALIZABLE";
  effect: CommitEffect;
  /** Pure payload parsing; throws a PAYLOAD_INVALID failure. */
  prepare(raw: unknown): Prepared;
}
