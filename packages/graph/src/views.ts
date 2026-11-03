import type { GraphReader, GraphPrincipal } from "./read.js";
import type { Provenance } from "./types.js";
const types = {
  prd: ["requirement", "acceptance_criterion", "decision", "risk", "open_issue"],
  research: ["question", "source", "excerpt", "claim", "hypothesis", "idea"],
  plan: ["plan", "milestone", "task", "acceptance_criterion", "risk"],
  handoff: ["handoff_note", "status_update"],
};
function text(value: string): string {
  return value.replace(/[\\`*_{}[\]<>#|]/g, "\\$&").replace(/[\r\n]+/g, " ");
}
function citation(p: Provenance): string {
  switch (p.kind) {
    case "repo":
      return `${text(p.repo)} @ ${p.commit}, ${text(p.path)}:${String(p.startLine)}-${String(p.endLine)}`;
    case "url":
      return text(p.ref);
    case "node":
      return `[node](#node-${p.ref})`;
    case "board_element":
      return `board ${p.boardId}, element ${text(p.elementId)} v${String(p.version)}`;
    default:
      return `${p.kind}: ${text(p.ref)}`;
  }
}
export async function renderView(
  reader: GraphReader,
  principal: GraphPrincipal,
  projectId: string,
  view: keyof typeof types,
  cursor?: string,
): Promise<{ markdown: string; truncated: boolean; nextCursor?: string; revision: number }> {
  if (!Object.hasOwn(types, view)) throw new Error("Unknown graph view");
  const result = await reader.viewPage(principal, projectId, types[view], cursor);
  let markdown = `# ${view.toUpperCase()}\n\nStructurally checked/applied; not factually verified.\n\nGraph revision: ${String(result.revision)}\n\n`;
  let truncated = result.truncated;
  let nextCursor: string | undefined;
  for (const node of result.nodes) {
    const maxBody = 1500;
    const shortened = node.body.length > maxBody;
    if (shortened) truncated = true;
    const relationships = result.edges
      .filter((e) => e.from === node.id || e.to === node.id)
      .map(
        (e) =>
          `- ${text(e.type)}: [node](#node-${e.from === node.id ? e.to : e.from})${e.type === "amends" ? ` (scope: ${text(typeof e.properties.scope === "string" ? e.properties.scope : "")}; rationale: ${text(typeof e.properties.rationale === "string" ? e.properties.rationale : "")})` : ""}${e.provenance.length ? " — " + e.provenance.map(citation).join("; ") : ""}`,
      )
      .join("\n");
    const section = `<a id="node-${node.id}"></a>\n## ${text(node.title)}\n\nType: ${node.type}${node.status ? " · " + text(node.status) : ""}\n\n${node.body.slice(0, maxBody)}${shortened ? "\n\n[Body truncated; read the node for full content.]" : ""}\n\n${relationships}\n\nSources: ${node.provenance.map(citation).join("; ")}\n\n`;
    if (Buffer.byteLength(markdown + section, "utf8") > 65000) {
      if (!nextCursor) throw new Error("Node citations exceed view budget");
      truncated = true;
      break;
    }
    markdown += section;
    // Restart after the last rendered node if the page byte budget is reached.
    nextCursor = node.id;
  }
  if (truncated)
    markdown += "\n[View truncated; continue with nextCursor or read individual nodes.]\n";
  return {
    markdown,
    truncated,
    ...(truncated && nextCursor ? { nextCursor } : {}),
    revision: result.revision,
  };
}
