import { describe, expect, it } from "vitest";
import {
  matchNodes,
  neighbourhood,
  neighbours,
  type FocusEdge,
  type FocusNode,
} from "../../apps/web/src/graph/focus.js";

const node = (id: string, title: string, type = "idea", body = ""): FocusNode => ({
  id,
  title,
  type,
  body,
});
const edge = (id: string, from: string, to: string, type = "supports"): FocusEdge => ({
  id,
  from,
  to,
  type,
});

const nodes = [
  node("a", "Protect the human whiteboard", "requirement", "Only humans change it"),
  node("b", "Agent writes go to AI boards", "decision"),
  node("c", "Contrasting research finding", "claim"),
  node("d", "Unrelated idea"),
];
const edges = [edge("e1", "a", "b", "implements"), edge("e2", "c", "a", "contradicts")];

describe("graph focus helpers", () => {
  it("returns a node, its direct neighbours and the edges between them", () => {
    const hood = neighbourhood(edges, "a");
    expect([...hood.nodes].sort()).toEqual(["a", "b", "c"]);
    expect([...hood.edges].sort()).toEqual(["e1", "e2"]);
    expect([...neighbourhood(edges, "d").nodes]).toEqual(["d"]);
  });

  it("matches every search word against title, type and body, ignoring case", () => {
    expect(matchNodes(nodes, "human")).toEqual(new Set(["a"]));
    expect(matchNodes(nodes, "CLAIM")).toEqual(new Set(["c"]));
    expect(matchNodes(nodes, "only change")).toEqual(new Set(["a"]));
    expect(matchNodes(nodes, "agent board")).toEqual(new Set(["b"]));
    expect(matchNodes(nodes, "  ")).toEqual(new Set());
    expect(matchNodes(nodes, "acceptance criterion")).toEqual(new Set());
  });

  it("lists neighbours in a stable order with the relation and its direction", () => {
    expect(neighbours(nodes, edges, "a")).toEqual([
      { id: "b", title: "Agent writes go to AI boards", relation: "implements", outgoing: true },
      { id: "c", title: "Contrasting research finding", relation: "contradicts", outgoing: false },
    ]);
    // Edges to nodes that are not loaded are skipped.
    expect(neighbours(nodes, [...edges, edge("e3", "a", "zz")], "a")).toHaveLength(2);
    expect(neighbours(nodes, edges, "d")).toEqual([]);
  });
});
