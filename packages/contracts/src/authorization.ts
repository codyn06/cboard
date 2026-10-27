import type { CedarAction } from "./operations.js";
import type { PrincipalKind } from "./records.js";
import type { Uuid } from "./ids.js";

export interface AuthorizationRequest {
  /** workspace_id comes from trusted membership, never the payload. */
  principal: { kind: PrincipalKind; id: Uuid; workspace_id: Uuid };
  action: CedarAction;
  resource: { kind: string; id: Uuid; workspace_id: Uuid };
  context: {
    on_behalf_of: Uuid;
    /** Present for ApplyProposal; lets policy tell Manual from Auto (INV-9). */
    authority_kind?: "Manual" | "Auto";
    /** Set when the principal generated the proposal being approved (INV-9 self-approval). */
    generated_by?: Uuid;
  };
}

export interface AuthorizationDecision {
  decision: "allow" | "deny";
  /** Evaluation errors/diagnostics. Any entry makes the result an error even when decision is allow (INV-26). */
  errors: string[];
}

/**
 * Narrow evaluator seam. The operation service imports only this, so the Cedar
 * package can be swapped for @cedar-policy/cedar-wasm. Implementations may throw;
 * callers treat a throw exactly like a non-empty `errors`.
 */
export interface AuthorizationEvaluator {
  evaluate(request: AuthorizationRequest): AuthorizationDecision;
}
