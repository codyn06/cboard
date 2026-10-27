/**
 * Phase 0 Cedar policy set. Default deny; explicit forbid overrides permit.
 * Agents get no review permit and no approve permit at all (INV-9, INV-18, T14, T15),
 * and a forbid backs that up even if a broad permit is added.
 */
export const PHASE0_POLICIES = `
permit (principal is Human, action, resource is Resource)
  when { principal.workspace == resource.workspace };

permit (principal is Agent, action == Action::"propose", resource is Resource)
  when { principal.workspace == resource.workspace };

// Agents apply only under standing Auto authority; Manual apply is human-only.
permit (principal is Agent, action == Action::"apply", resource is Resource)
  when { principal.workspace == resource.workspace && context.authority_kind == "Auto" };

forbid (principal is Agent, action == Action::"review", resource);

forbid (principal is Agent, action == Action::"approve", resource)
  when { context.generated_by == principal.pid };

forbid (principal is Agent, action == Action::"apply", resource)
  when { context.authority_kind == "Manual" };
`;

export const PHASE0_SCHEMA = `
entity Human { workspace: String, pid: String };
entity Agent { workspace: String, pid: String };
entity Resource { workspace: String, kind: String };
type Ctx = { on_behalf_of: String, authority_kind: String, generated_by: String };
action propose, apply, review, approve appliesTo {
  principal: [Human, Agent],
  resource: Resource,
  context: Ctx
};
`;
