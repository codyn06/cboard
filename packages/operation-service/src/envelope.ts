import {
  OPERATION_NAMES,
  RECORD_KINDS,
  isUuidV7,
  type OperationEnvelope,
  type Uuid,
} from "@cboard/contracts";
import { OpFailure, reject } from "./errors.js";
import { Obj } from "./payload.js";

const ACTIONS = ["propose", "apply", "review", "approve"] as const;

function parse(raw: unknown, where: string): OperationEnvelope {
  const o = new Obj(raw, where);
  const actor = o.obj("actor");
  const authz = o.obj("authz_context");
  const policyRef = authz.has("policy_ref") ? authz.obj("policy_ref") : null;
  const grantRef = authz.has("grant_ref") ? authz.obj("grant_ref") : null;
  const causation = o.obj("causation");
  const lease = o.has("lease") ? o.obj("lease") : null;
  const envelope: OperationEnvelope = {
    operation_id: o.uuid("operation_id"),
    workspace_id: o.uuid("workspace_id"),
    name: o.oneOf("name", OPERATION_NAMES),
    actor: {
      kind: actor.oneOf("kind", ["human", "agent"] as const),
      id: actor.uuid("id"),
      job_id: actor.optUuid("job_id"),
    },
    on_behalf_of: o.uuid("on_behalf_of"),
    authz_context: {
      action: authz.oneOf("action", ACTIONS),
      policy_ref: policyRef
        ? { id: policyRef.uuid("id"), revision: policyRef.int("revision", 1) }
        : null,
      approval_id: authz.optUuid("approval_id"),
      grant_ref: grantRef
        ? { job_id: grantRef.uuid("job_id"), revision: grantRef.int("revision", 1) }
        : null,
    },
    targets: o.arr("targets").map((t, i) => {
      const target = new Obj(t, `${where}.targets[${String(i)}]`);
      const expected = target.optInt("expected_revision", 1);
      const parsed = {
        kind: target.oneOf("kind", RECORD_KINDS),
        id: target.uuid("id"),
        expected_revision: expected,
      };
      target.done();
      return parsed;
    }),
    causation: {
      job_id: causation.optUuid("job_id"),
      operation_id: causation.optUuid("operation_id"),
    },
    idempotency_key: o.str("idempotency_key"),
    lease: lease
      ? { worker_id: lease.str("worker_id"), fencing_token: lease.int("fencing_token") }
      : null,
    payload: o.any("payload"),
  };
  actor.done();
  policyRef?.done();
  grantRef?.done();
  authz.done();
  causation.done();
  lease?.done();
  o.done();
  return envelope;
}

/** Envelope shape errors surface as ENVELOPE_INVALID rather than PAYLOAD_INVALID. */
export function parseEnvelope(raw: unknown, where = "envelope"): OperationEnvelope {
  try {
    return parse(raw, where);
  } catch (error) {
    if (error instanceof OpFailure && error.failure.outcome === "REJECTED") {
      throw reject("ENVELOPE_INVALID", error.failure.explanation);
    }
    throw error;
  }
}

/** Best-effort operation id for receipts of unparseable envelopes. */
export function operationIdOf(raw: unknown): Uuid | null {
  if (typeof raw === "object" && raw !== null && "operation_id" in raw) {
    return isUuidV7(raw.operation_id) ? raw.operation_id : null;
  }
  return null;
}
