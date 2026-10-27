import { newId } from "@cboard/contracts";
import type { AuthorizationRequest } from "@cboard/contracts";
import { CedarAuthorizationEvaluator, PHASE0_POLICIES, PHASE0_SCHEMA } from "@cboard/authorization";
import * as cedar from "@cedar-policy/cedar-wasm/nodejs";
import { describe, expect, it } from "vitest";

const workspace = newId();
const BROAD_PERMIT = `${PHASE0_POLICIES}\npermit (principal, action, resource);`;

function request(
  kind: "human" | "agent",
  action: AuthorizationRequest["action"],
  context: Partial<AuthorizationRequest["context"]> = {},
  principalId = newId(),
): AuthorizationRequest {
  return {
    principal: { kind, id: principalId, workspace_id: workspace },
    action,
    resource: { kind: "Proposal", id: newId(), workspace_id: workspace },
    context: { on_behalf_of: newId(), ...context },
  };
}

describe("Phase 0 Cedar policy set", () => {
  const strict = new CedarAuthorizationEvaluator();
  const broad = new CedarAuthorizationEvaluator(BROAD_PERMIT);

  it("validates against the Phase 0 schema", () => {
    const answer = cedar.validate({
      schema: PHASE0_SCHEMA,
      policies: { staticPolicies: PHASE0_POLICIES },
    });
    expect(answer.type).toBe("success");
    if (answer.type === "success") expect(answer.validationErrors).toEqual([]);
  });

  it("denies by default for a principal in another workspace", () => {
    const r = request("human", "apply");
    r.principal.workspace_id = newId();
    expect(strict.evaluate(r)).toEqual({ decision: "deny", errors: [] });
  });

  it("T14_INV9_INV18 agent review denied even under a broad permit", () => {
    expect(broad.evaluate(request("agent", "review")).decision).toBe("deny");
    expect(broad.evaluate(request("human", "review")).decision).toBe("allow");
  });

  it("T15_INV9 agent self-approval denied even under a broad permit; no approve permit exists", () => {
    const agentId = newId();
    const self = request("agent", "approve", { generated_by: agentId }, agentId);
    expect(broad.evaluate(self).decision).toBe("deny");
    expect(strict.evaluate(request("agent", "approve", { generated_by: newId() })).decision).toBe(
      "deny",
    );
    expect(strict.evaluate(request("human", "approve", { generated_by: newId() })).decision).toBe(
      "allow",
    );
  });

  it("T15b_manual_apply_human_only", () => {
    const manual = { authority_kind: "Manual" } as const;
    const auto = { authority_kind: "Auto" } as const;
    expect(strict.evaluate(request("agent", "apply", manual)).decision).toBe("deny");
    expect(broad.evaluate(request("agent", "apply", manual)).decision).toBe("deny");
    expect(strict.evaluate(request("agent", "apply", auto)).decision).toBe("allow");
    expect(strict.evaluate(request("human", "apply", manual)).decision).toBe("allow");
  });

  it("INV26 surfaces evaluation errors even when the decision is allow", () => {
    const erroring = new CedarAuthorizationEvaluator(
      `${PHASE0_POLICIES}\npermit (principal, action, resource) when { context.missing > 1 };`,
    );
    const result = erroring.evaluate(request("human", "apply"));
    expect(result.decision).toBe("allow");
    expect(result.errors).toHaveLength(1);
    expect(result.errors[0]).toContain("missing");
  });
});
