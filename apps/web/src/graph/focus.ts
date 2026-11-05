/**
 * Focus-and-context helpers for the graph view (research: "search, show context, expand on
 * demand"; fade what is not related instead of hiding it). Pure functions, so they are unit
 * tested without a canvas.
 */
export interface FocusNode {
  id: string;
  title: string;
  type: string;
  body?: string | null;
}
export interface FocusEdge {
  id: string;
  from: string;
  to: string;
  type: string;
}

/** The node, its direct neighbours, and the edges that connect them to it. */
export function neighbourhood(
  edges: readonly FocusEdge[],
  id: string,
): { nodes: Set<string>; edges: Set<string> } {
  const nodes = new Set([id]);
  const touching = new Set<string>();
  for (const e of edges)
    if (e.from === id || e.to === id) {
      nodes.add(e.from === id ? e.to : e.from);
      touching.add(e.id);
    }
  return { nodes, edges: touching };
}

/** Nodes whose title, type or body contains every word of the query (case-insensitive). */
export function matchNodes(nodes: readonly FocusNode[], query: string): Set<string> {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  if (!words.length) return new Set();
  const found = new Set<string>();
  for (const n of nodes) {
    const text = `${n.title} ${n.type.replaceAll("_", " ")} ${n.body ?? ""}`.toLowerCase();
    if (words.every((w) => text.includes(w))) found.add(n.id);
  }
  return found;
}

export interface Neighbour {
  id: string;
  title: string;
  relation: string;
  /** True when the edge points from the focused node to this one. */
  outgoing: boolean;
}

/** The loaded neighbours of a node, for keyboard walking, in edge order. */
export function neighbours(
  nodes: readonly FocusNode[],
  edges: readonly FocusEdge[],
  id: string,
): Neighbour[] {
  const byId = new Map(nodes.map((n) => [n.id, n]));
  const out: Neighbour[] = [];
  for (const e of edges) {
    if (e.from !== id && e.to !== id) continue;
    const other = byId.get(e.from === id ? e.to : e.from);
    if (other)
      out.push({ id: other.id, title: other.title, relation: e.type, outgoing: e.from === id });
  }
  return out;
}
