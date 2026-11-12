import { posix } from "node:path";
import type { Node } from "web-tree-sitter";
import type { LanguageAdapter } from "./types.js";

/** Methods are named `Type.Method`; exported means the declared name starts with an upper-case letter. */
function declaration(node: Node) {
  const name = node.childForFieldName("name")?.text;
  if (!name) return undefined;
  const exported = /^\p{Lu}/u.test(name);
  if (node.type !== "method_declaration") return { name, exported };
  const receiver = node.childForFieldName("receiver")?.descendantsOfType("type_identifier")[0];
  return { name: receiver ? `${receiver.text}.${name}` : name, exported };
}

/** Module path declared by the nearest `go.mod` above the file, with the folder holding it. */
function nearestModule(fromPath: string, read: (path: string) => string | undefined) {
  for (let dir = posix.dirname(fromPath); ; dir = posix.dirname(dir)) {
    const text = read(posix.join(dir, "go.mod"));
    const module = text && /^\s*module\s+"?([^\s"]+)"?/m.exec(text)?.[1];
    if (module) return { module, dir };
    if (dir === ".") return undefined;
  }
}

/**
 * An import path under the module path of the nearest `go.mod` names a package folder. The edge
 * goes to every `.go` file of that folder except `_test.go` files (a package is its files, so no
 * single representative is chosen). Standard-library and external paths get no edge.
 */
function resolveImport(
  source: string,
  fromPath: string,
  files: ReadonlySet<string>,
  read: (path: string) => string | undefined = () => undefined,
) {
  const found = nearestModule(fromPath, read);
  if (!found || (source !== found.module && !source.startsWith(`${found.module}/`)))
    return undefined;
  const folder = posix.join(found.dir, source.slice(found.module.length));
  const inFolder = [...files].filter(
    (p) => posix.dirname(p) === folder && p.endsWith(".go") && !p.endsWith("_test.go"),
  );
  return inFolder.length ? inFolder.sort() : undefined;
}

export const goAdapter: LanguageAdapter = {
  grammar: { builtin: "go" },
  queries: "go",
  declaration,
  resolveImport,
};
