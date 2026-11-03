import type {
  GraphEdge,
  GraphNode,
  GraphQuery,
  GraphResult,
  Layer,
  NodeDetail,
  NodeTypeInfo,
  Principal,
  Registry,
  ViewName,
  ViewRelated,
  ViewResult,
  ViewSection,
} from "../shared/types";
import { HttpError } from "./errors";
import { can } from "./policy";
import type { Store } from "./store";

// ---------------------------------------------------------------------------
// Registry (product-definition section 4). Shape names are Cytoscape shapes.
// ---------------------------------------------------------------------------

const LAYER_LABELS: Record<Layer, string> = {
  research: "Research",
  planning: "Planning",
  handoff: "Handoff / status",
  whiteboard: "Whiteboard",
  project_context: "Project context",
};

const NODE_TYPES: NodeTypeInfo[] = [
  { type: "question", layer: "research", label: "Question", shape: "ellipse", color: "#1f77b4" },
  { type: "source", layer: "research", label: "Source", shape: "rectangle", color: "#17becf" },
  {
    type: "excerpt",
    layer: "research",
    label: "Excerpt",
    shape: "cut-rectangle",
    color: "#6baed6",
  },
  { type: "claim", layer: "research", label: "Claim", shape: "round-rectangle", color: "#3182bd" },
  {
    type: "evidence_link",
    layer: "research",
    label: "Evidence link",
    shape: "tag",
    color: "#08519c",
  },
  {
    type: "hypothesis",
    layer: "research",
    label: "Hypothesis",
    shape: "diamond",
    color: "#5b9bd5",
  },
  { type: "idea", layer: "research", label: "Idea", shape: "star", color: "#9ecae1" },
  {
    type: "requirement",
    layer: "planning",
    label: "Requirement",
    shape: "rectangle",
    color: "#2ca02c",
  },
  { type: "decision", layer: "planning", label: "Decision", shape: "hexagon", color: "#238b45" },
  { type: "plan", layer: "planning", label: "Plan", shape: "octagon", color: "#74c476" },
  { type: "milestone", layer: "planning", label: "Milestone", shape: "triangle", color: "#a1d99b" },
  { type: "task", layer: "planning", label: "Task", shape: "round-rectangle", color: "#41ab5d" },
  { type: "risk", layer: "planning", label: "Risk", shape: "vee", color: "#d62728" },
  {
    type: "open_issue",
    layer: "planning",
    label: "Open issue",
    shape: "pentagon",
    color: "#ff7f0e",
  },
  {
    type: "status_update",
    layer: "handoff",
    label: "Status update",
    shape: "barrel",
    color: "#9467bd",
  },
  {
    type: "handoff_note",
    layer: "handoff",
    label: "Handoff note",
    shape: "rhomboid",
    color: "#7b4ea3",
  },
  {
    type: "board_interpretation",
    layer: "whiteboard",
    label: "Board interpretation",
    shape: "concave-hexagon",
    color: "#e6a700",
  },
  {
    type: "repository",
    layer: "project_context",
    label: "Repository",
    shape: "barrel",
    color: "#7f7f7f",
  },
  {
    type: "module",
    layer: "project_context",
    label: "Module",
    shape: "cut-rectangle",
    color: "#8c8c8c",
  },
  { type: "file", layer: "project_context", label: "File", shape: "rectangle", color: "#a0a0a0" },
  { type: "symbol", layer: "project_context", label: "Symbol", shape: "ellipse", color: "#b4b4b4" },
  {
    type: "dependency",
    layer: "project_context",
    label: "Dependency",
    shape: "tag",
    color: "#696969",
  },
  { type: "config", layer: "project_context", label: "Config", shape: "diamond", color: "#595959" },
];

const RELATIONS = [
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
];

export const NODE_TYPE_MAP = new Map(NODE_TYPES.map((t) => [t.type, t] as const));
export const RELATION_SET = new Set(RELATIONS);
export const MAX_BODY_BYTES = 8192;

export function layerOf(type: string): Layer | undefined {
  return NODE_TYPE_MAP.get(type)?.layer;
}

export function getRegistry(): Registry {
  const layers = (Object.keys(LAYER_LABELS) as Layer[]).map((layer) => ({
    layer,
    label: LAYER_LABELS[layer],
    nodeTypes: NODE_TYPES.filter((t) => t.layer === layer),
  }));
  return {
    layers,
    nodeTypes: NODE_TYPES,
    relations: RELATIONS.map((type) => ({ type, label: type.replace(/_/g, " ") })),
  };
}

// ---------------------------------------------------------------------------
// Reads
// ---------------------------------------------------------------------------

function requireGraphRead(
  store: Store,
  principal: Principal,
  projectId: string,
): { readContext: boolean } {
  const d = can(store, principal, "graph.read", { projectId });
  if (!d.allow) throw new HttpError(d.status, d.code, d.message);
  return { readContext: can(store, principal, "graph.read_context", { projectId }).allow };
}

function visibleGraph(
  store: Store,
  projectId: string,
  readContext: boolean,
): { nodes: GraphNode[]; edges: GraphEdge[] } {
  const nodes = store
    .nodesOf(projectId)
    .filter((n) => readContext || n.layer !== "project_context");
  const ids = new Set(nodes.map((n) => n.id));
  const edges = store.edgesOf(projectId).filter((e) => ids.has(e.from) && ids.has(e.to));
  return { nodes, edges };
}

export function queryGraph(
  store: Store,
  principal: Principal,
  projectId: string,
  q: GraphQuery = {},
): GraphResult {
  const { readContext } = requireGraphRead(store, principal, projectId);
  const { nodes, edges } = visibleGraph(store, projectId, readContext);
  const limit = Math.min(Math.max(q.limit ?? 200, 1), 300);
  const depth = Math.min(Math.max(q.depth ?? 1, 0), 2);

  let pool = nodes;
  if (q.nodeId) {
    const reach = new Set<string>([q.nodeId]);
    let frontier = [q.nodeId];
    for (let d = 0; d < depth; d++) {
      const next: string[] = [];
      for (const e of edges) {
        for (const [a, b] of [
          [e.from, e.to],
          [e.to, e.from],
        ] as const) {
          if (frontier.includes(a) && !reach.has(b)) {
            reach.add(b);
            next.push(b);
          }
        }
      }
      frontier = next;
    }
    pool = nodes.filter((n) => reach.has(n.id));
  }
  const text = q.text?.trim().toLowerCase();
  const filtered = pool.filter((n) => {
    if (q.types?.length && !q.types.includes(n.type)) return false;
    if (q.layers?.length && !q.layers.includes(n.layer)) return false;
    if (text) {
      const hay = [n.title, n.body, ...n.aliases].join("\n").toLowerCase();
      if (!hay.includes(text)) return false;
    }
    return true;
  });
  filtered.sort((a, b) => a.createdAt.localeCompare(b.createdAt) || a.id.localeCompare(b.id));
  const truncated = filtered.length > limit;
  const picked = filtered.slice(0, limit);
  const ids = new Set(picked.map((n) => n.id));
  return { nodes: picked, edges: edges.filter((e) => ids.has(e.from) && ids.has(e.to)), truncated };
}

export function getNode(store: Store, principal: Principal, nodeId: string): NodeDetail {
  const node = store.state.nodes[nodeId];
  if (!node) throw new HttpError(404, "NOT_FOUND", "Not found.");
  const { readContext } = requireGraphRead(store, principal, node.projectId);
  if (!readContext && node.layer === "project_context")
    throw new HttpError(404, "NOT_FOUND", "Not found.");
  const edges: NodeDetail["edges"] = [];
  for (const e of store.edgesOf(node.projectId)) {
    if (e.from !== nodeId && e.to !== nodeId) continue;
    const otherId = e.from === nodeId ? e.to : e.from;
    const other = store.state.nodes[otherId];
    if (!other || (!readContext && other.layer === "project_context")) continue;
    edges.push({
      ...e,
      direction: e.from === nodeId ? "out" : "in",
      otherId,
      otherTitle: other.title,
    });
  }
  return { node, edges };
}

// ---------------------------------------------------------------------------
// Views
// ---------------------------------------------------------------------------

const VIEW_TITLES: Record<ViewName, string> = {
  prd: "Product requirements (generated)",
  research: "Research summary (generated)",
  plan: "Plan (generated)",
  handoff: "Handoff (generated)",
};

export function isViewName(v: string): v is ViewName {
  return v === "prd" || v === "research" || v === "plan" || v === "handoff";
}

export function renderView(
  store: Store,
  principal: Principal,
  projectId: string,
  view: ViewName,
): ViewResult {
  const d = can(store, principal, "view.read", { projectId });
  if (!d.allow) throw new HttpError(d.status, d.code, d.message);
  // Views never include project_context nodes (private by default).
  const { nodes, edges } = visibleGraph(store, projectId, false);
  const byId = new Map(nodes.map((n) => [n.id, n] as const));
  const ofType = (t: string): GraphNode[] =>
    nodes
      .filter((n) => n.type === t)
      .sort((a, b) => a.createdAt.localeCompare(b.createdAt) || a.id.localeCompare(b.id));

  const related = (n: GraphNode, relations: string[]): ViewRelated[] => {
    const out: ViewRelated[] = [];
    for (const e of edges) {
      if (!relations.includes(e.type)) continue;
      if (e.to === n.id) {
        const o = byId.get(e.from);
        if (o) out.push({ relation: e.type, direction: "in", nodeId: o.id, title: o.title });
      } else if (e.from === n.id) {
        const o = byId.get(e.to);
        if (o) out.push({ relation: e.type, direction: "out", nodeId: o.id, title: o.title });
      }
    }
    return out;
  };
  const section = (heading: string, list: GraphNode[], relations?: string[]): ViewSection => ({
    heading,
    nodes: list.map((n) => (relations ? { ...n, related: related(n, relations) } : n)),
  });
  const newestFirst = (list: GraphNode[]): GraphNode[] =>
    [...list].sort((a, b) => b.createdAt.localeCompare(a.createdAt));

  let sections: ViewSection[];
  switch (view) {
    case "prd":
      sections = [
        section("Requirements", ofType("requirement")),
        section("Decisions", ofType("decision")),
        section("Risks", ofType("risk")),
        section("Open issues", ofType("open_issue")),
      ];
      break;
    case "research":
      sections = [
        section("Questions", ofType("question"), ["answers"]),
        section("Sources", ofType("source")),
        section("Claims", ofType("claim"), ["supports", "contradicts", "qualifies"]),
        section("Hypotheses", ofType("hypothesis"), ["supports", "contradicts"]),
        section("Ideas", ofType("idea")),
      ];
      break;
    case "plan":
      sections = [
        section("Plans", ofType("plan")),
        section("Milestones", ofType("milestone")),
        section("Tasks", ofType("task"), ["depends_on", "blocks"]),
      ];
      break;
    case "handoff":
      sections = [
        section("Handoff notes (latest first)", newestFirst(ofType("handoff_note"))),
        section("Status updates (latest first)", newestFirst(ofType("status_update"))),
      ];
      break;
  }

  const project = store.getProject(projectId);
  const title = `${project?.name ?? projectId}: ${VIEW_TITLES[view]}`;
  const md: string[] = [
    `# ${title}`,
    "",
    "> Structurally checked, not verified. Generated from the project graph by agents' contributions; humans view only.",
    "",
  ];
  for (const s of sections) {
    md.push(`## ${s.heading}`, "");
    if (s.nodes.length === 0) md.push("_None yet._", "");
    for (const n of s.nodes) {
      const status = n.status ? ` (${n.status})` : "";
      md.push(`### [${n.title}](#node:${n.id})${status}`, "");
      if (n.body.trim()) md.push(n.body.trim(), "");
      for (const r of n.related ?? []) {
        const arrow = r.direction === "out" ? r.relation : `${r.relation} (incoming)`;
        md.push(`- ${arrow}: [${r.title}](#node:${r.nodeId})`);
      }
      if (n.related?.length) md.push("");
    }
  }
  return { view, title, sections, markdown: md.join("\n") };
}
