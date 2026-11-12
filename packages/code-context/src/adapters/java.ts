import type { Node } from "web-tree-sitter";
import type { LanguageAdapter } from "./types.js";

/** Exported means `public`; interface members are public without saying so. */
function declaration(node: Node) {
  const name = node.childForFieldName("name")?.text;
  if (!name) return undefined;
  const modifiers = node.children.find((c) => c.type === "modifiers");
  const exported =
    !!modifiers?.children.some((c) => c.type === "public") ||
    node.parent?.type === "interface_body";
  return { name, exported };
}

/**
 * `import a.b.C;` (or `import static a.b.C.m;`, or a nested type `a.b.C.D`) resolves to the one
 * file whose path ends with `a/b/C.java`, under any source root (`src/main/java/`, ...). Wildcard,
 * ambiguous and external imports get no edge.
 */
function resolveImport(source: string, _fromPath: string, files: ReadonlySet<string>) {
  const name = /^import\s+(?:static\s+)?([\w.]+)\s*;/.exec(source.trim())?.[1];
  if (!name) return undefined;
  const parts = name.split(".");
  for (let n = parts.length; n >= 1; n--) {
    const suffix = `${parts.slice(0, n).join("/")}.java`;
    const matches = [...files].filter((p) => p === suffix || p.endsWith(`/${suffix}`));
    if (matches.length === 1) return matches[0];
    if (matches.length > 1) return undefined;
  }
  return undefined;
}

export const javaAdapter: LanguageAdapter = {
  grammar: { builtin: "java" },
  queries: "java",
  declaration,
  resolveImport,
};
