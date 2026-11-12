import type { Node } from "web-tree-sitter";

/** Where a language's tree-sitter grammar (a wasm file) comes from. */
export type GrammarSource =
  /** `@vscode/tree-sitter-wasm/wasm/tree-sitter-<name>.wasm`. */
  | { builtin: string }
  /** `grammars/manifest.json` entry for this language; the file's sha256 is verified before loading. */
  | { vendored: string };

/** A same-file name use found by an adapter heuristic; resolved to an inferred edge after parsing. */
export interface Use {
  name: string;
  type: string;
  line: number;
}

/** Where the walk is when it hands a node to an adapter heuristic. */
export interface WalkContext {
  /** Graph key of the enclosing file. */
  file: string;
  /** Graph key of the nearest enclosing symbol, or `file` at top level. */
  parent: string;
  /** Qualified names of the enclosing symbols. */
  scope: string[];
}

/**
 * Everything the extractor needs for one language. Queries live in `queries/<dir>/`:
 * - symbols: captures `@symbol` (kind = node type), `@function` (kind "function") or `@type` (kind "type") on declarations.
 * - imports: each pattern captures `@import` (the statement) and `@source` (the module specifier
 *   text) or `@source.string` (a quoted string literal; the quotes are stripped).
 */
export interface LanguageAdapter {
  grammar: GrammarSource;
  /** Directory under `queries/` holding `symbols.scm` and `imports.scm`. */
  queries: string;
  /**
   * Maps an import specifier to a file in the snapshot, or undefined when it is not a file of this
   * repository (package, alias) or is ambiguous; an array gives one edge per file (a Go package,
   * a C# namespace). `read` returns the text of a snapshot file or of a manifest such as `go.mod`.
   * Without it, imports produce no edges.
   */
  resolveImport?: (
    source: string,
    fromPath: string,
    files: ReadonlySet<string>,
    /** Text of another loaded file of the snapshot (project files, manifests such as go.mod). */
    read: (path: string) => string | undefined,
  ) => string | string[] | undefined;
  /**
   * Names a captured declaration when the node has no `name` field (a decorated definition) and/or
   * overrides its kind and exported flag (default: node type, and "inside an export statement").
   */
  declaration?: (node: Node) => { name: string; kind?: string; exported?: boolean } | undefined;
  /** Symbol name when the declaration has no `name` field (e.g. `f = function() end`). */
  symbolName?: (node: Node) => string | undefined;
  /** True when the language's own export rule (not an `export` statement) exposes this declaration. */
  isExported?: (node: Node, name: string) => boolean;
  /** Extra per-node heuristics (calls, references, implements, ...); the result becomes inferred edges. */
  uses?: (node: Node, context: WalkContext) => Use[];
}
