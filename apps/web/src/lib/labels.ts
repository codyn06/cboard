import type { Receipt } from "@cboard/contracts";
import type { OpResult } from "./http.js";
import type { ReviewStatus } from "./model.js";

/**
 * Honest wording (INV-30, INV-18, INV-4). Structural validity is never shown as verification, a
 * review is a human judgment and not a proof, and numbers carry the kind they actually have.
 */

export const STRUCTURE_NOTE =
  "Structure valid: the operation service accepted this record's shape and references. This is not verification that the evidence supports the claim.";

export function reviewLabel(status: ReviewStatus): string {
  switch (status) {
    case "unreviewed":
      return "Unreviewed by a human";
    case "reviewed":
      return "Reviewed by a human (a judgment, not proof)";
    case "rejected":
      return "Rejected by a human review";
    case "changes_requested":
      return "Changes requested by a human review";
  }
}

export type NumberKind = "reported" | "computed" | "hypothetical" | "unclassified";

export interface NumberToken {
  text: string;
  start: number;
  end: number;
  kind: NumberKind;
}

const NUMBER = /[-+]?\d[\d,]*(?:\.\d+)?%?/g;

/**
 * Finds numbers and gives each the kind INV-4 allows for where it appears. A number inside an
 * anchored excerpt is reported. This slice has no ResultReference or labeled scenario, so a
 * number typed into a claim is "unclassified": it is not computed, reported or hypothetical
 * until it is bound to something that makes it one of those.
 */
export function numberTokens(text: string, where: "excerpt" | "claim"): NumberToken[] {
  const kind: NumberKind = where === "excerpt" ? "reported" : "unclassified";
  return [...text.matchAll(NUMBER)].map((m) => ({
    text: m[0],
    start: m.index,
    end: m.index + m[0].length,
    kind,
  }));
}

export const NUMBER_KIND_LABEL: Record<NumberKind, string> = {
  reported: "reported (anchored excerpt)",
  computed: "computed (result reference)",
  hypothetical: "hypothetical (labeled scenario)",
  unclassified: "unclassified (no source binding yet)",
};

/** Plain-language outcome of one submitted operation, for the visible action log. */
export function describeOutcome(result: OpResult): { ok: boolean; text: string } {
  switch (result.kind) {
    case "transport_error":
      return {
        ok: false,
        text: `Outcome unknown (${result.message}). Retry resends the same envelope and key.`,
      };
    case "refused":
      return { ok: false, text: `Refused (${String(result.status)} ${result.code}).` };
    case "receipt":
      return describeReceipt(result.receipt);
  }
}

export function describeReceipt(receipt: Receipt): { ok: boolean; text: string } {
  switch (receipt.outcome) {
    case "ACCEPTED":
      return { ok: true, text: "Accepted." };
    case "REJECTED":
      return { ok: false, text: `Rejected: ${receipt.reason_code}. ${receipt.explanation}` };
    case "CONFLICTED":
      return {
        ok: false,
        text: `Conflicted: ${receipt.reason_code}. Another change landed first; reload and try again.`,
      };
  }
}
