import type {
  OperationEnvelope,
  OperationName,
  StructuralValidator,
  Uuid,
  ValidationReport,
  ValidationResult,
} from "@cboard/contracts";
import { OpFailure } from "./errors.js";

/** Operations a proposal patch may carry (contracts: ApplyProposal allowlist). */
export const PROPOSAL_CHILD_OPERATIONS: readonly OperationName[] = [
  "AddSource",
  "CreateExcerpt",
  "CreateClaim",
  "ReviseClaim",
  "CreateEvidenceRelationship",
  "CreateCard",
];

export interface PatchInput {
  workspace_id: Uuid;
  generator: Uuid;
  operations: OperationEnvelope[];
  dependencies: { operation_id: Uuid; depends_on: Uuid[] }[];
}

const SHAPES_REVISION = "phase0-1";

/** Kahn ordering, stable in the order operations were listed; null when cyclic. */
export function topoOrder(ids: Uuid[], deps: Map<Uuid, Uuid[]>): Uuid[] | null {
  const done = new Set<Uuid>();
  const order: Uuid[] = [];
  while (order.length < ids.length) {
    const next = ids.find(
      (id) => !done.has(id) && (deps.get(id) ?? []).every((d) => done.has(d) || !ids.includes(d)),
    );
    if (next === undefined) return null;
    done.add(next);
    order.push(next);
  }
  return order;
}

/**
 * D1 structural rules as pure application code. Passing means well-formed only;
 * it is never verification or review (INV-30).
 */
export class Phase0StructuralValidator implements StructuralValidator {
  constructor(private readonly checkPayload: (name: OperationName, payload: unknown) => void) {}

  validate(input: unknown): ValidationReport {
    const patch = input as PatchInput;
    const results: ValidationResult[] = [];
    const add = (
      focus: string,
      path: string,
      value: unknown,
      shape: string,
      constraint: string,
      severity: ValidationResult["severity"],
      message: string,
    ): void => {
      results.push({
        focus_node: focus,
        path,
        value,
        source_shape: shape,
        constraint,
        severity,
        message,
      });
    };

    const ids = new Set<Uuid>();
    for (const op of patch.operations) {
      const focus = op.operation_id;
      if (ids.has(focus)) {
        add(
          focus,
          "operation_id",
          focus,
          "patch:UniqueOperation",
          "unique",
          "violation",
          "duplicate child operation ID",
        );
      }
      ids.add(focus);
      if (!PROPOSAL_CHILD_OPERATIONS.includes(op.name)) {
        add(
          focus,
          "name",
          op.name,
          "patch:AllowedOperation",
          "in-allowlist",
          "violation",
          `${op.name} cannot be carried in a proposal`,
        );
        continue;
      }
      if (op.workspace_id !== patch.workspace_id) {
        add(
          focus,
          "workspace_id",
          op.workspace_id,
          "patch:SameWorkspace",
          "equals",
          "violation",
          "child belongs to another workspace",
        );
      }
      if (op.actor.id !== patch.generator) {
        add(
          focus,
          "actor.id",
          op.actor.id,
          "patch:GenerationAttribution",
          "equals-generator",
          "violation",
          "child actor must be the proposal generator",
        );
      }
      try {
        this.checkPayload(op.name, op.payload);
      } catch (error) {
        if (!(error instanceof OpFailure) || error.failure.outcome !== "REJECTED") throw error;
        add(
          focus,
          "payload",
          null,
          `patch:${op.name}Payload`,
          "closed-payload",
          "violation",
          error.failure.explanation,
        );
      }
      if (op.name === "ReviseClaim") {
        add(
          focus,
          "name",
          op.name,
          "patch:ReassessmentImpact",
          "review-recommended",
          "warning",
          "revising a claim flags its relationships for reassessment",
        );
      }
    }

    const depMap = new Map<Uuid, Uuid[]>();
    for (const dep of patch.dependencies) {
      if (!ids.has(dep.operation_id)) {
        add(
          dep.operation_id,
          "dependencies",
          dep.operation_id,
          "patch:KnownDependency",
          "known-operation",
          "violation",
          "dependency names an unknown child",
        );
      }
      for (const target of dep.depends_on) {
        if (!ids.has(target)) {
          add(
            dep.operation_id,
            "dependencies.depends_on",
            target,
            "patch:KnownDependency",
            "known-operation",
            "violation",
            "dependency target is unknown",
          );
        }
      }
      depMap.set(dep.operation_id, dep.depends_on);
    }
    if (results.every((r) => r.severity !== "violation") && topoOrder([...ids], depMap) === null) {
      add(
        patch.generator,
        "dependencies",
        null,
        "patch:Acyclic",
        "acyclic",
        "violation",
        "dependency graph has a cycle",
      );
    }

    return {
      conforms: results.every((r) => r.severity !== "violation"),
      shapes_revision: SHAPES_REVISION,
      results,
    };
  }
}
