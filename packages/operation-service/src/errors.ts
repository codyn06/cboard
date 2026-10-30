import type {
  ConflictReasonCode,
  CurrentRevision,
  RejectReasonCode,
  SourceMatch,
  ValidationReport,
} from "@cboard/contracts";

export type Failure =
  | {
      outcome: "REJECTED";
      reason_code: RejectReasonCode;
      explanation: string;
      repair_report?: ValidationReport;
      identity_conflicts?: SourceMatch[];
    }
  | {
      outcome: "CONFLICTED";
      reason_code: ConflictReasonCode;
      current_revisions: CurrentRevision[];
      duplicate?: SourceMatch;
    };

/** Thrown inside a transaction to roll it back and answer with REJECTED/CONFLICTED. */
export class OpFailure extends Error {
  constructor(readonly failure: Failure) {
    super(failure.outcome === "REJECTED" ? failure.explanation : failure.reason_code);
    this.name = "OpFailure";
  }
}

export function reject(
  reason_code: RejectReasonCode,
  explanation: string,
  repair_report?: ValidationReport,
): OpFailure {
  return new OpFailure({
    outcome: "REJECTED",
    reason_code,
    explanation,
    ...(repair_report ? { repair_report } : {}),
  });
}

export function conflict(
  reason_code: ConflictReasonCode,
  current_revisions: CurrentRevision[],
): OpFailure {
  return new OpFailure({ outcome: "CONFLICTED", reason_code, current_revisions });
}
