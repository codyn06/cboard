import { posix } from "node:path";
import type { Node } from "web-tree-sitter";
import type { LanguageAdapter } from "./types.js";

/** Name, kind and exported flag of a def/class, or of a decorated one (named after what it wraps). */
function declaration(node: Node) {
  const inner = node.type === "decorated_definition" ? node.childForFieldName("definition") : node;
  const name = inner?.childForFieldName("name")?.text;
  if (!inner || !name) return undefined;
  // A leading underscore marks a private name; dunders (`__init__`) count as exported.
  return { name, kind: inner.type, exported: !name.startsWith("_") || /^__.*__$/.test(name) };
}

/** Imported names of a `from x import a as b, (c)` tail or of an `import a.b as c, d` list. */
const names = (text: string) =>
  text
    .replace(/#.*$/gm, "")
    .replace(/[()\\]/g, " ")
    .split(",")
    .map((part) => /[\w.]+/.exec(part)?.[0])
    .filter((n): n is string => !!n);

/** Directory ("" or "src") holding the package that a dotted name starts with, if any. */
const absoluteRoot = (dotted: string, files: ReadonlySet<string>) =>
  ["", "src"].find((root) =>
    files.has(posix.join(root, dotted.split(".")[0] ?? "", "__init__.py")),
  );

/**
 * `source` is the whole import statement. Relative imports resolve against the importing file's
 * package; absolute ones only into packages (folders with `__init__.py`) under the repo root or `src/`.
 * shortcut: a statement with several names yields one edge (the first that resolves), and
 * a `from` import never resolves `__init__.py` re-exports of a name.
 */
function resolveImport(source: string, fromPath: string, files: ReadonlySet<string>) {
  const text = source.trim();
  const module = (stem: string) =>
    [`${stem}.py`, posix.join(stem, "__init__.py")].find((p) => files.has(p));
  const from = /^from\s+(\.*)([\w.]*)\s+import\s+([^]*)$/.exec(text);
  if (from) {
    const [, dots = "", dotted = "", imported = ""] = from;
    let root: string | undefined;
    if (dots) {
      root = posix.dirname(fromPath);
      for (let i = 1; i < dots.length; i++) root = posix.dirname(root);
    } else root = absoluteRoot(dotted, files);
    if (root === undefined) return undefined;
    const pkg = posix.join(root, dotted.replaceAll(".", "/"));
    for (const name of names(imported)) {
      const submodule = module(posix.join(pkg, name));
      if (submodule) return submodule;
    }
    return dotted
      ? module(pkg)
      : files.has(posix.join(pkg, "__init__.py"))
        ? posix.join(pkg, "__init__.py")
        : undefined;
  }
  const plain = /^import\s+([^]*)$/.exec(text);
  for (const name of names(plain?.[1] ?? "")) {
    const root = absoluteRoot(name, files);
    const target =
      root === undefined ? undefined : module(posix.join(root, name.replaceAll(".", "/")));
    if (target) return target;
  }
  return undefined;
}

export const pythonAdapter: LanguageAdapter = {
  grammar: { builtin: "python" },
  queries: "python",
  declaration,
  resolveImport,
};
