import { posix } from "node:path";
import type { Node } from "web-tree-sitter";
import type { LanguageAdapter } from "./types.js";

// Parents that make a declaration file-level (or a class member); anything else is a local.
const CONTAINERS = new Set([
  "translation_unit",
  "declaration_list",
  "field_declaration_list",
  "preproc_if",
  "preproc_ifdef",
  "preproc_else",
  "preproc_elif",
  "template_declaration",
  "linkage_specification",
]);

const KINDS: Record<string, string> = {
  struct_specifier: "struct",
  union_specifier: "union",
  enum_specifier: "enum",
  class_specifier: "class",
  type_definition: "typedef",
  alias_declaration: "typedef",
  namespace_definition: "namespace",
};

/** Innermost name of a declarator chain, and whether the chain passes a function declarator. */
function declarator(node: Node | null) {
  let current = node;
  let isFunction = false;
  while (current) {
    if (current.type === "function_declarator") isFunction = true;
    const next =
      current.childForFieldName("declarator") ??
      (current.type === "parenthesized_declarator" ? current.firstNamedChild : null);
    if (!next) break;
    current = next;
  }
  return { name: current?.text, isFunction };
}

/** `Class::method` is named `Class.method`, like the qualified names of the other adapters. */
const tidy = (name: string) => name.replace(/\s+/g, "").replace(/^::/, "").replaceAll("::", ".");

const isStatic = (node: Node) =>
  node.children.some((c) => c.type === "storage_class_specifier" && c.text === "static");

/**
 * Empty name = not a symbol (a local, a variable, a `struct` that a typedef already names).
 * Exported = not `static` at file scope; methods and types count as exported.
 */
function declaration(node: Node) {
  const none = { name: "" };
  const parent = node.parent;
  if (!parent || !CONTAINERS.has(parent.type)) return none;
  const member = parent.type === "field_declaration_list";
  let name: string | undefined;
  let kind = KINDS[node.type] ?? "function";
  if (node.type === "function_definition" || node.type === "declaration") {
    const found = declarator(node.childForFieldName("declarator"));
    // Prototypes are only kept when they are not class members (the class lists its own).
    if (!found.isFunction || (node.type === "declaration" && member)) return none;
    name = found.name;
    kind = member ? "method" : "function";
  } else if (node.type === "type_definition") {
    name = declarator(node.childForFieldName("declarator")).name;
  } else name = node.childForFieldName("name")?.text;
  if (!name) return none;
  return { name: tidy(name), kind, exported: member || !isStatic(node) };
}

/** `#include "x.h"`: next to the including file, then from the repository root, then `include/`. */
const resolveImport: NonNullable<LanguageAdapter["resolveImport"]> = (source, fromPath, files) =>
  [
    posix.join(posix.dirname(fromPath), source),
    posix.normalize(source),
    posix.join("include", source),
  ].find((candidate) => files.has(candidate));

// shortcut: `.h` always maps to C (see languages.ts); a C++ header is parsed with the C grammar,
// so one with classes is flagged parseError. Upgrade by sniffing `class`/`namespace`/`template`.
export const cFamilyAdapters: Record<string, LanguageAdapter> = {
  c: { grammar: { vendored: "c" }, queries: "c", declaration, resolveImport },
  cpp: { grammar: { builtin: "cpp" }, queries: "cpp", declaration, resolveImport },
};
