import type { Node } from "web-tree-sitter";
import type { LanguageAdapter } from "./types.js";

const KEYWORDS = new Set(["class", "struct", "enum", "actor", "extension"]);

const access = (node: Node) =>
  node.children
    .find((c) => c.type === "modifiers")
    ?.children.find((c) => c.type === "visibility_modifier")?.text;

/**
 * Exported = `public` or `open`. Without a modifier, members of a protocol or of an extension
 * take the access of their enclosing declaration; everything else is internal.
 */
function exported(node: Node): boolean {
  const own = access(node);
  if (own) return own === "public" || own === "open";
  const owner = node.parent?.parent;
  return owner?.type === "protocol_declaration" ||
    (owner?.type === "class_declaration" && owner.children.some((c) => c.type === "extension"))
    ? exported(owner)
    : false;
}

function declaration(node: Node) {
  const name = node.childForFieldName("name")?.text.replace(/\s+/g, "");
  if (!name) return undefined;
  let kind = "function";
  if (node.type === "protocol_declaration") kind = "protocol";
  else if (node.type === "class_declaration")
    kind = node.children.find((c) => !c.isNamed && KEYWORDS.has(c.type))?.type ?? "class";
  else if (node.parent?.type.endsWith("_body")) kind = "method";
  return { name, kind, exported: exported(node) };
}

// Swift resolves files by module, not by path, so there is no resolveImport: imports add no edges.
// An extension is named after the type it extends, so it merges with that type's symbol in the same file.
export const swiftAdapter: LanguageAdapter = {
  grammar: { vendored: "swift" },
  queries: "swift",
  declaration,
};
