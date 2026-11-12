import type { Node } from "web-tree-sitter";
import type { LanguageAdapter } from "./types.js";

/** Exported means `public`; interface members are public without saying so. */
function declaration(node: Node) {
  const name = node.childForFieldName("name")?.text;
  if (!name) return undefined;
  const exported =
    node.children.some((c) => c.type === "modifier" && c.text === "public") ||
    node.parent?.parent?.type === "interface_declaration";
  return { name, exported };
}

// Namespace name to the files declaring it, built once per snapshot (the `files` set identifies it).
const indexes = new WeakMap<ReadonlySet<string>, Map<string, string[]>>();
function namespaces(files: ReadonlySet<string>, read: (path: string) => string | undefined) {
  let index = indexes.get(files);
  if (!index) {
    index = new Map();
    for (const path of [...files].sort())
      if (path.endsWith(".cs"))
        for (const [, name = ""] of (read(path) ?? "").matchAll(/^\s*namespace\s+([\w.]+)/gm))
          index.set(name, [...(index.get(name) ?? []), path]);
    indexes.set(files, index);
  }
  return index;
}

/**
 * `using A.B;` names a namespace, not a file: the edge goes to every `.cs` file that declares
 * `namespace A.B` (block or file-scoped form), excluding the importing file. For `using static
 * A.B.T;` and `using X = A.B.T;` the target is a type, so the namespace is tried as written and
 * then without its last segment. Namespaces declared in no snapshot file (System, packages) get no edge.
 */
function resolveImport(
  source: string,
  fromPath: string,
  files: ReadonlySet<string>,
  read: (path: string) => string | undefined = () => undefined,
) {
  const parsed = /^(?:global\s+)?using\s+(static\s+)?(?:\w+\s*=\s*)?(?:global::)?([\w.]+)\s*;/.exec(
    source.trim(),
  );
  if (!parsed) return undefined;
  const name = parsed[2] ?? "";
  const index = namespaces(files, read);
  const outer = name.includes(".") ? name.slice(0, name.lastIndexOf(".")) : undefined;
  const candidates = parsed[1] || /using\s+\w+\s*=/.test(source) ? [name, outer] : [name];
  const found = candidates.flatMap((ns) => (ns ? (index.get(ns) ?? []) : []));
  const targets = [...new Set(found)].filter((p) => p !== fromPath);
  return targets.length ? targets : undefined;
}

export const csharpAdapter: LanguageAdapter = {
  grammar: { builtin: "c-sharp" },
  queries: "csharp",
  declaration,
  resolveImport,
};
