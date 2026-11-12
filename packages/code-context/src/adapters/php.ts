import { posix } from "node:path";
import type { Node } from "web-tree-sitter";
import type { LanguageAdapter } from "./types.js";

/** Methods are public unless marked `private` or `protected`; everything else counts as exported. */
function isExported(node: Node): boolean {
  if (node.type !== "method_declaration") return true;
  const visibility = node.children.find((c) => c.type === "visibility_modifier")?.text;
  return visibility !== "private" && visibility !== "protected";
}

/**
 * `source` is the argument of require/include: `'x.php'`, `__DIR__ . '/x.php'` or the same in
 * parentheses, resolved relative to the including file. Interpolated or computed paths do not resolve.
 * shortcut: `use` namespace imports and PSR-4 maps from composer.json are not followed.
 */
const resolveImport: NonNullable<LanguageAdapter["resolveImport"]> = (source, fromPath, files) => {
  const text = source.trim().replace(/^\(([^]*)\)$/, "$1");
  const literal =
    /^(?:(?:__DIR__|dirname\s*\(\s*__FILE__\s*\))\s*\.\s*)?(["'])([^"'$\\{]+)\1$/.exec(text.trim());
  const path = literal?.[2];
  if (!path) return undefined;
  const target = posix.join(posix.dirname(fromPath), path.replace(/^\/+/, ""));
  return files.has(target) ? target : undefined;
};

export const phpAdapter: LanguageAdapter = {
  grammar: { builtin: "php" },
  queries: "php",
  isExported,
  resolveImport,
};
