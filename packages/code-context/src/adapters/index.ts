import { Parser, type Node } from "web-tree-sitter";
import { compileQuery, loadGrammar } from "./grammar.js";
import { csharpAdapter } from "./csharp.js";
import { goAdapter } from "./go.js";
import { javaAdapter } from "./java.js";
import { extraAdapters } from "./extra-languages.js";
import { pythonAdapter } from "./python.js";
import { luaAdapters } from "./lua-family.js";
import { rustAdapter } from "./rust.js";
import { typescriptAdapters } from "./typescript.js";
import type { LanguageAdapter } from "./types.js";

export type { GrammarSource, LanguageAdapter, Use, WalkContext } from "./types.js";

/** Adapters by language name (the values of the table in languages.ts). One entry per parsed language. */
const adapters: Record<string, LanguageAdapter> = {
  ...typescriptAdapters,
  python: pythonAdapter,
  ...luaAdapters,
  go: goAdapter,
  rust: rustAdapter,
  java: javaAdapter,
  csharp: csharpAdapter,
  ...extraAdapters,
};

export const adapterFor = (language: string): LanguageAdapter | undefined => adapters[language];
export const parsedLanguages = (): string[] => Object.keys(adapters);

/** An import statement found by the adapter's import query. */
export interface ImportMatch {
  /** Module specifier, quotes stripped. */
  source: string;
  /** Start line (1-based) of the whole statement. */
  line: number;
}

/** A parser plus the adapter's queries, ready to run on one file. The caller must `delete()` it. */
export async function openAdapter(adapter: LanguageAdapter) {
  const language = await loadGrammar(adapter.grammar);
  const parser = new Parser();
  parser.setLanguage(language);
  const symbols = compileQuery(language, adapter.queries, "symbols.scm");
  const imports = compileQuery(language, adapter.queries, "imports.scm");
  return {
    parser,
    /** Declaration nodes by node id: kind is "function" for `@function` captures, else the node type. */
    symbolNodes: (root: Node): Map<number, string | undefined> => {
      const found = new Map<number, string | undefined>();
      for (const match of symbols.matches(root))
        for (const { name, node } of match.captures)
          if (name === "symbol") found.set(node.id, undefined);
          else if (name === "function" || name === "type") found.set(node.id, name);
      return found;
    },
    /** Import statements by node id. */
    importNodes: (root: Node): Map<number, ImportMatch> => {
      const found = new Map<number, ImportMatch>();
      for (const match of imports.matches(root)) {
        const statement = match.captures.find((c) => c.name === "import")?.node;
        const captured = match.captures.find((c) => c.name.startsWith("source"));
        if (!statement || !captured) continue;
        found.set(statement.id, {
          source:
            captured.name === "source.string"
              ? captured.node.text.slice(1, -1)
              : captured.node.text,
          line: statement.startPosition.row + 1,
        });
      }
      return found;
    },
  };
}
