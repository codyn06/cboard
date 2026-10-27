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
