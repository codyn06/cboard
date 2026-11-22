import * as cedar from "@cedar-policy/cedar-wasm/nodejs";

export const GRAPH_POLICIES = `
permit(principal, action == Action::"graph.read", resource) when {
 (principal.kind == "anonymous" && resource.public) ||
 (principal.kind == "human" && (context.member || resource.public)) ||
 (principal.kind == "agent" && (resource.public || (context.member && context.scopes.contains("graph:read"))))
};
permit(principal, action == Action::"graph.contribute", resource) when {
 principal.kind == "agent" && context.writer && context.member &&
 (context.scopes.contains("graph:contribute") || context.scopes.contains("graph:context"))
};
forbid(principal, action == Action::"graph.contribute", resource) when { principal.kind != "agent" };
permit(principal, action == Action::"graph.publish", resource) when {
 context.member && context.writer &&
 (principal.kind == "human" ||
  (principal.kind == "agent" && context.scopes.contains("graph:contribute")))
};
permit(principal, action == Action::"board.read", resource) when {
 (principal.kind == "anonymous" && resource.public) ||
 (principal.kind == "human" && (context.member || resource.public)) ||
 (principal.kind == "agent" && (resource.public || (context.member && context.scopes.contains("board:read"))))
};
permit(principal, action == Action::"board.write", resource) when {
 principal.kind == "agent" && context.member && context.writer &&
 context.scopes.contains("board:write") && resource.surface == "ai"
};
forbid(principal, action == Action::"board.write", resource) when {
 principal.kind != "agent" || resource.surface != "ai"
};
permit(principal, action == Action::"journal.read", resource) when {
 (principal.kind == "human" && context.member) ||
 (principal.kind == "agent" && context.member &&
  (context.scopes.contains("graph:read") || context.scopes.contains("board:read")))
};
permit(principal, action == Action::"journal.write", resource) when {
 (principal.kind == "human" && context.writer && resource.surface == "human") ||
 (principal.kind == "agent" && context.member && context.writer &&
  context.scopes.contains("graph:contribute") && resource.surface == "ai")
};
forbid(principal, action == Action::"journal.write", resource) when {
 (principal.kind == "human" && resource.surface != "human") ||
 (principal.kind == "agent" && resource.surface != "ai") ||
 principal.kind == "anonymous"
};
`;

export function evaluateGraphPolicy(
  input: {
    kind: string;
    action: string;
    public: boolean;
    member: boolean;
    writer: boolean;
    scopes: string[];
    surface?: string;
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
        {
          uid: resource,
          attrs: { public: input.public, surface: input.surface ?? "" },
          parents: [],
        },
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
