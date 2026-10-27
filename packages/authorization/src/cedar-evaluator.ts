import type {
  AuthorizationDecision,
  AuthorizationEvaluator,
  AuthorizationRequest,
} from "@cboard/contracts";
import * as cedar from "@cedar-policy/cedar-wasm/nodejs";
import { PHASE0_POLICIES } from "./policies.js";

const PRINCIPAL_TYPE = { human: "Human", agent: "Agent" } as const;

/**
 * Evaluator backed by cedar-wasm. The higher-level cedar-authorization wrapper is
 * not used: it discards `diagnostics.errors` on allow, which would let an
 * allow-plus-error result fail open (INV-26).
 */
export class CedarAuthorizationEvaluator implements AuthorizationEvaluator {
  constructor(private readonly policies: string = PHASE0_POLICIES) {}

  evaluate(request: AuthorizationRequest): AuthorizationDecision {
    const principal = { type: PRINCIPAL_TYPE[request.principal.kind], id: request.principal.id };
    const resource = { type: "Resource", id: request.resource.id };
    const workspace = request.resource.workspace_id;
    const answer = cedar.isAuthorized({
      principal,
      action: { type: "Action", id: request.action },
      resource,
      context: {
        on_behalf_of: request.context.on_behalf_of,
        authority_kind: request.context.authority_kind ?? "None",
        generated_by: request.context.generated_by ?? "",
      },
      policies: { staticPolicies: this.policies },
      entities: [
        {
          uid: principal,
          attrs: { workspace: request.principal.workspace_id, pid: request.principal.id },
          parents: [],
        },
        { uid: resource, attrs: { workspace, kind: request.resource.kind }, parents: [] },
      ],
    });
    if (answer.type === "failure") {
      return { decision: "deny", errors: answer.errors.map((e) => e.message) };
    }
    const { decision, diagnostics } = answer.response;
    return {
      decision,
      errors: diagnostics.errors.map((e) => `${e.policyId}: ${e.error.message}`),
    };
  }
}
