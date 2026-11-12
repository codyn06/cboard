import { posix } from "node:path";
import type { Node } from "web-tree-sitter";
import type { LanguageAdapter } from "./types.js";

/** Methods of an `impl` block are named `Type.method`; exported means any `pub` / `pub(...)`. */
function declaration(node: Node) {
  const name = node.childForFieldName("name")?.text;
  if (!name) return undefined;
  const exported = node.children.some((c) => c.type === "visibility_modifier");
  const impl = node.parent?.parent;
  if (impl?.type !== "impl_item") return { name, exported };
  const type = /^[\w:]+/.exec(impl.childForFieldName("type")?.text ?? "")?.[0];
  return { name: type ? `${type.split("::").pop() ?? type}.${name}` : name, exported };
}

const ROOT_FILES = ["lib.rs", "main.rs", "mod.rs"];
/** Folder holding the child modules of a module file (`a.rs` owns `a/`, `mod.rs` and crate roots own their folder). */
const childDir = (file: string) =>
  ROOT_FILES.includes(posix.basename(file))
    ? posix.dirname(file)
    : posix.join(posix.dirname(file), posix.basename(file, ".rs"));

/** Module file defined by a folder: `dir.rs`, `dir/mod.rs`, or the crate root when `dir` is `src`. */
const moduleOfDir = (dir: string, files: ReadonlySet<string>) =>
  [`${dir}.rs`, ...ROOT_FILES.map((f) => posix.join(dir, f))].find((p) => files.has(p));

const child = (file: string, name: string, files: ReadonlySet<string>) =>
  [`${name}.rs`, posix.join(name, "mod.rs")]
    .map((p) => posix.join(childDir(file), p))
    .find((p) => files.has(p));

const parent = (file: string, files: ReadonlySet<string>) =>
  moduleOfDir(
    ROOT_FILES.includes(posix.basename(file))
      ? posix.dirname(posix.dirname(file))
      : posix.dirname(file),
    files,
  );

/** `src/lib.rs` or `src/main.rs` of the crate whose `Cargo.toml` is nearest above the file. */
function crateRoot(fromPath: string, files: ReadonlySet<string>) {
  for (let dir = posix.dirname(fromPath); ; dir = posix.dirname(dir)) {
    if (files.has(posix.join(dir, "Cargo.toml")))
      return ["lib.rs", "main.rs"].map((f) => posix.join(dir, "src", f)).find((p) => files.has(p));
    if (dir === ".") return undefined;
  }
}

/**
 * `source` is a whole `use` statement, or the name of a `mod foo;`. `mod foo;` resolves next to the declaring file (Rust 2018 layout:
 * inside `src/a.rs` it is `src/a/foo.rs` or `src/a/foo/mod.rs`). `use` paths starting `crate`,
 * `self` or `super` walk module files as far as they exist; trailing item names are ignored, and a
 * `{a, b}` list resolves those that are modules. External crates and file-level-only: `use`
 * and `mod` inside inline modules or functions are not read.
 * shortcut: no `#[path]` attributes and no 2015-style `use a::b` paths, add when a repo needs them.
 */
function resolveImport(source: string, fromPath: string, files: ReadonlySet<string>) {
  const text = source.trim();
  if (/^\w+$/.test(text)) return child(fromPath, text, files); // `mod foo;` (the name only)
  const use =
    /^(?:pub(?:\([^)]*\))?\s+)?use\s+(?:::)?([\w:]+?)(?:::\s*(\{[^}]*\}|\*)|\s+as\s|\s*;|\s*$)/.exec(
      text,
    );
  const [first, ...rest] = (use?.[1] ?? "").split("::");
  if (!first || !["crate", "self", "super"].includes(first)) return undefined;
  const start = first === "crate" ? crateRoot(fromPath, files) : fromPath;
  // `super` is walked as a segment (each one steps up a module); `crate` and `self` only pick the start.
  return start
    ? walk(start, first === "super" ? [first, ...rest] : rest, use?.[2], fromPath, files)
    : undefined;
}

function walk(
  start: string,
  segments: string[],
  list: string | undefined,
  fromPath: string,
  files: ReadonlySet<string>,
) {
  let current = start;
  for (const segment of segments) {
    if (segment === "super") {
      const up = parent(current, files);
      if (!up) return undefined;
      current = up;
      continue;
    }
    const next = child(current, segment, files);
    if (!next) break;
    current = next;
  }
  const members = (list?.match(/\b\w+/g) ?? [])
    .map((name) => child(current, name, files))
    .filter((p): p is string => !!p);
  const targets = members.length ? members : [current];
  const result = targets.filter((p) => p !== fromPath);
  return result.length ? result : undefined;
}

export const rustAdapter: LanguageAdapter = {
  grammar: { builtin: "rust" },
  queries: "rust",
  declaration,
  resolveImport,
};
