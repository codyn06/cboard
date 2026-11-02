import type { CurrentRevision, OperationEnvelope, RecordKind, Uuid } from "@cboard/contracts";
import type { RecordRow, Tx } from "@cboard/postgres";
import { conflict, reject } from "./errors.js";
import type { Declared, Deps, OpCtx, WriteResult } from "./types.js";

export function makeCtx(tx: Tx, env: OperationEnvelope, deps: Deps): OpCtx {
  const results: WriteResult[] = [];
  const principal = { kind: env.actor.kind, id: env.actor.id };
  const ws = env.workspace_id;

  const current = (kind: RecordKind, id: Uuid): Promise<RecordRow | null> =>
    tx.current(ws, kind, id);

  /**
   * COL-02: the envelope's expected revision for a target this operation has not yet
   * written, or null. Under READ COMMITTED a later read can see a head committed after
   * checkTargets; it must never replace the client's precondition.
   */
  const precondition = (kind: RecordKind, id: Uuid): number | null => {
    if (results.some((r) => r.kind === kind && r.id === id)) return null;
    return env.targets.find((t) => t.kind === kind && t.id === id)?.expected_revision ?? null;
  };
  const stale = (kind: RecordKind, id: Uuid, revision: number | null) =>
    conflict("STALE_PRECONDITION", [{ kind, id, revision }]);

  return {
    tx,
    env,
    deps,
    now: deps.now().toISOString(),
    results,
    authz: null,
    current,
    async require(kind, id) {
      const row = await current(kind, id);
      if (!row) throw reject("REFERENCE_MISSING", `${kind} ${id} does not exist`);
      // Checked before the caller validates state, so a stale read cannot surface as REJECTED.
      const expected = precondition(kind, id);
      if (expected !== null && row.revision !== expected) throw stale(kind, id, row.revision);
      return row;
    },
    async create(kind, id, content) {
      if (await current(kind, id)) throw conflict("ALREADY_EXISTS", [{ kind, id, revision: 1 }]);
      await tx.insertRevision({
        workspace_id: ws,
        kind,
        id,
        revision: 1,
        content,
        created_by: principal,
        created_operation_id: env.operation_id,
      });
      await tx.insertHead(ws, kind, id, 1);
      results.push({ kind, id, revision: 1 });
    },
    async revise(kind, id, expected, content) {
      const declared = precondition(kind, id);
      if (declared !== null && expected !== declared) {
        const now = await current(kind, id);
        throw stale(kind, id, now?.revision ?? null);
      }
      const next = expected + 1;
      if (!(await tx.advanceHead(ws, kind, id, expected))) {
        const now = await current(kind, id);
        throw conflict("STALE_PRECONDITION", [{ kind, id, revision: now?.revision ?? null }]);
      }
      await tx.insertRevision({
        workspace_id: ws,
        kind,
        id,
        revision: next,
        content,
        created_by: principal,
        created_operation_id: env.operation_id,
      });
      results.push({ kind, id, revision: next });
      return next;
    },
  };
}

/**
 * COL-02: every declared write/dependency must be covered by `targets`, and every
 * target's expected revision must match the current visible head.
 */
export async function checkTargets(
  tx: Tx,
  env: OperationEnvelope,
  declared: Declared[],
): Promise<void> {
  for (const d of declared) {
    const target = env.targets.find((t) => t.kind === d.kind && t.id === d.id);
    if (!target) throw reject("ENVELOPE_INVALID", `targets omit ${d.kind} ${d.id}`);
    if ((d.mode === "create") !== (target.expected_revision === null)) {
      throw reject(
        "ENVELOPE_INVALID",
        `target ${d.kind} ${d.id} must ${d.mode === "create" ? "have null" : "carry an"} expected_revision`,
      );
    }
  }
  const currents: CurrentRevision[] = [];
  let stale = false;
  let mismatch = false;
  for (const t of env.targets) {
    const row = await tx.current(env.workspace_id, t.kind, t.id);
    const revision = row?.revision ?? null;
    currents.push({ kind: t.kind, id: t.id, revision });
    if (revision !== t.expected_revision) {
      mismatch = true;
      if (t.expected_revision !== null) stale = true;
    }
  }
  if (mismatch) throw conflict(stale ? "STALE_PRECONDITION" : "ALREADY_EXISTS", currents);
}
