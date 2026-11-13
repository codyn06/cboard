export const NODE_LAYERS = {
  question: "research",
  source: "research",
  excerpt: "research",
  claim: "research",
  hypothesis: "research",
  idea: "research",
  requirement: "planning",
  acceptance_criterion: "planning",
  decision: "planning",
  plan: "planning",
  milestone: "planning",
  task: "planning",
  risk: "planning",
  open_issue: "planning",
  status_update: "handoff",
  handoff_note: "handoff",
  board_interpretation: "whiteboard",
  repository: "project_context",
  module: "project_context",
  file: "project_context",
  symbol: "project_context",
  dependency: "project_context",
  config: "project_context",
  document_page: "documents",
} as const;
export const RELATIONS = [
  "supports",
  "contradicts",
  "qualifies",
  "derived_from",
  "answers",
  "implements",
  "depends_on",
  "blocks",
  "supersedes",
  "part_of",
  "mentions",
  "contains",
  "imports",
  "calls",
  "references",
  "tests",
  "amends",
] as const;
export type NodeType = keyof typeof NODE_LAYERS;
export type Layer = (typeof NODE_LAYERS)[NodeType];
export function registry() {
  return {
    layers: [...new Set(Object.values(NODE_LAYERS))].map((layer) => ({
      layer,
      nodeTypes: Object.entries(NODE_LAYERS)
        .filter(([, l]) => l === layer)
        .map(([type]) => ({ type, layer })),
    })),
    nodeTypes: Object.entries(NODE_LAYERS).map(([type, layer]) => ({ type, layer })),
    relations: RELATIONS.map((type) => ({ type })),
  };
}
