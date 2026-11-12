import { posix } from "node:path";
import type { Node } from "web-tree-sitter";
import type { LanguageAdapter, Use, WalkContext } from "./types.js";

/** Relative imports only; `./x.js` may mean `./x.ts`. Unique match among the snapshot's files wins. */
function resolveImport(source: string, fromPath: string, files: ReadonlySet<string>) {
  if (!source.startsWith(".")) return undefined;
  const target = posix.normalize(posix.join(posix.dirname(fromPath), source));
  const candidates = [
    target,
    ...[".ts", ".tsx", ".js", ".jsx", "/index.ts", "/index.tsx", "/index.js", "/index.jsx"].map(
      (ext) => target + ext,
    ),
    ...(/\.js$/.test(target)
      ? [target.replace(/\.js$/, ".ts"), target.replace(/\.js$/, ".tsx")]
      : []),
  ].filter((p) => files.has(p));
  return new Set(candidates).size === 1 ? candidates[0] : undefined;
}

/** Same-file name heuristics: calls of plain identifiers, type references, implements clauses. */
function uses(node: Node, { file, parent }: WalkContext): Use[] {
  if (parent === file) return [];
  const line = node.startPosition.row + 1;
  const found: Use[] = [];
  if (node.type === "call_expression") {
    const target = node.childForFieldName("function");
    if (target?.type === "identifier") found.push({ name: target.text, type: "calls", line });
  }
  if (node.type === "type_identifier" && node.parent?.childForFieldName("name")?.id !== node.id)
    found.push({ name: node.text, type: "references", line });
  if (node.type === "implements_clause")
    for (const target of node.namedChildren)
      if (target.type === "type_identifier")
        found.push({ name: target.text, type: "implements", line });
  return found;
}

const typescript = (name: string): LanguageAdapter => ({
  grammar: { builtin: name },
  queries: "typescript",
  resolveImport,
  uses,
});
const javascript: LanguageAdapter = {
  grammar: { builtin: "javascript" },
  queries: "javascript",
  resolveImport,
  uses,
};

export const typescriptAdapters: Record<string, LanguageAdapter> = {
  typescript: typescript("typescript"),
  tsx: typescript("tsx"),
  javascript,
  jsx: javascript,
};
