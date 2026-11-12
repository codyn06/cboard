import type { Node } from "web-tree-sitter";
import type { LanguageAdapter } from "./types.js";

const visibility = (node: Node) =>
  node.children
    .find((c) => c.type === "modifiers")
    ?.children.find((c) => c.type === "visibility_modifier")?.text;

function declaration(node: Node) {
  const name = node.childForFieldName("name")?.text;
  if (!name) return undefined;
  const modifiers = node.children.find((c) => c.type === "modifiers");
  let kind = "function";
  if (node.type === "object_declaration") kind = "object";
  else if (node.type === "class_declaration")
    kind = node.children.some((c) => c.type === "interface")
      ? "interface"
      : modifiers?.text.split(/\s+/).includes("enum")
        ? "enum"
        : "class";
  else if (node.parent?.type === "class_body" || node.parent?.type === "enum_class_body")
    kind = "method";
  const access = visibility(node);
  return { name, kind, exported: access !== "private" && access !== "internal" };
}

// Kotlin sources are indexed by package directory: `a.b.C` is a file ending in `a/b/C.kt`.
const suffixIndexes = new WeakMap<ReadonlySet<string>, Map<string, string[]>>();
function byBaseName(files: ReadonlySet<string>) {
  let index = suffixIndexes.get(files);
  if (!index) {
    index = new Map();
    for (const file of files)
      if (file.endsWith(".kt")) {
        const base = file.slice(file.lastIndexOf("/") + 1);
        index.set(base, [...(index.get(base) ?? []), file]);
      }
    suffixIndexes.set(files, index);
  }
  return index;
}

/**
 * `source` is the whole import. `import a.b.C` resolves to the one file ending in `a/b/C.kt`
 * (also `a.b.C.member` through `C.kt`). Star imports, aliases' targets that match no file and
 * ambiguous matches add no edge.
 */
const resolveImport: NonNullable<LanguageAdapter["resolveImport"]> = (source, _from, files) => {
  const match = /^import\s+([\w.`]+?)(\.\*)?\s*(?:as\s+\w+)?\s*;?$/.exec(source.trim());
  if (!match || match[2]) return undefined;
  const parts = (match[1] ?? "").replaceAll("`", "").split(".");
  const index = byBaseName(files);
  for (let end = parts.length; end >= 2; end--) {
    const suffix = `${parts.slice(0, end).join("/")}.kt`;
    const base = `${parts[end - 1] ?? ""}.kt`;
    const hits = (index.get(base) ?? []).filter((f) => f === suffix || f.endsWith(`/${suffix}`));
    if (hits.length === 1) return hits[0];
    if (hits.length > 1) return undefined;
  }
  return undefined;
};

export const kotlinAdapter: LanguageAdapter = {
  grammar: { vendored: "kotlin" },
  queries: "kotlin",
  declaration,
  resolveImport,
};
