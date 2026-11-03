import * as cedar from "@cedar-policy/cedar-wasm/nodejs";

export const GRAPH_POLICIES = `
permit(principal, action == Action::"graph.read", resource) when {
 (principal.kind == "anonymous" && resource.public) ||
 (principal.kind == "human" && (context.member || resource.public)) ||
 (principal.kind == "agent" && context.member && context.scopes.contains("graph:read"))
};
permit(principal, action == Action::"graph.contribute", resource) when {
 principal.kind == "agent" && context.writer && context.member &&
 (context.scopes.contains("graph:contribute") || context.scopes.contains("graph:context"))
};
forbid(principal, action == Action::"graph.contribute", resource) when { principal.kind != "agent" };
`;

export function evaluateGraphPolicy(
  input: {
    kind: string;
    action: string;
    public: boolean;
    member: boolean;
    writer: boolean;
    scopes: string[];
  },
  policies = GRAPH_POLICIES,
): boolean {
  try {
    const principal = { type: "Principal", id: "caller" };
    const resource = { type: "Project", id: "target" };
    const result = cedar.isAuthorized({
      principal,
      resource,
      action: { type: "Action", id: input.action },
      policies: { staticPolicies: policies },
      context: { member: input.member, writer: input.writer, scopes: input.scopes },
      entities: [
        { uid: principal, attrs: { kind: input.kind }, parents: [] },
        { uid: resource, attrs: { public: input.public }, parents: [] },
      ],
    });
    return (
      result.type === "success" &&
      result.response.decision === "allow" &&
      result.response.diagnostics.errors.length === 0
    );
  } catch {
    return false;
  }
}
