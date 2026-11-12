import { posix } from "node:path";
import type { Node } from "web-tree-sitter";
import type { LanguageAdapter } from "./types.js";

const VISIBILITY = new Set(["public", "private", "protected"]);

/** `class A::B` is named `A.B`. */
const symbolName = (node: Node) => node.childForFieldName("name")?.text.replaceAll("::", ".");

/**
 * Instance methods are exported unless private or protected: either after a bare `private` /
 * `protected` line in the same body, or wrapped as `private def x`. Classes, modules and singleton
 * methods count as exported.
 * shortcut: `private :name` and `private_class_method` calls are not followed.
 */
function isExported(node: Node, name: string): boolean {
  if (node.type !== "method") return true;
  if (name === "initialize") return false;
  const wrapper = node.parent?.type === "argument_list" ? node.parent.parent : undefined;
  const wrapped = wrapper?.childForFieldName("method")?.text;
  if (wrapped && VISIBILITY.has(wrapped)) return wrapped === "public";
  for (let s = node.previousNamedSibling; s; s = s.previousNamedSibling)
    if (s.type === "identifier" && VISIBILITY.has(s.text)) return s.text === "public";
  return true;
}

/**
 * `source` is the whole call. `require_relative "x"` is relative to the file; `require "x"` only
 * resolves to `lib/x.rb`. Only plain string literals resolve.
 */
const resolveImport: NonNullable<LanguageAdapter["resolveImport"]> = (source, fromPath, files) => {
  const call = /^(require_relative|require)\b\s*\(?\s*(["'])([^"'#\\]+)\2/.exec(source.trim());
  const name = call?.[3];
  if (!name) return undefined;
  const file = name.endsWith(".rb") ? name : `${name}.rb`;
  const target =
    call[1] === "require_relative"
      ? posix.join(posix.dirname(fromPath), file)
      : posix.join("lib", file);
  return files.has(target) ? target : undefined;
};

export const rubyAdapter: LanguageAdapter = {
  grammar: { builtin: "ruby" },
  queries: "ruby",
  symbolName,
  isExported,
  resolveImport,
};
