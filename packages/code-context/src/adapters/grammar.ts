import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import { Language, Parser, Query } from "web-tree-sitter";
import type { GrammarSource } from "./types.js";

const require = createRequire(import.meta.url);
// Resolved from the module URL so it works from `src` and from the published `dist` layout alike.
const packageFile = (relative: string) =>
  fileURLToPath(new URL(`../../${relative}`, import.meta.url));

/** One `grammars/manifest.json` entry: a wasm file shipped in the package, pinned by hash. */
export interface VendoredGrammar {
  file: string;
  source: string;
  version: string;
  sha256: string;
  licence: string;
}
export interface GrammarManifest {
  grammars: Record<string, VendoredGrammar>;
}

/** Bytes of a vendored grammar after checking the manifest's sha256; throws on a mismatch. */
export function readVendoredGrammar(
  language: string,
  dir = packageFile("grammars"),
  manifest: GrammarManifest = JSON.parse(
    readFileSync(`${dir}/manifest.json`, "utf8"),
  ) as GrammarManifest,
): Buffer {
  const entry = manifest.grammars[language];
  if (!entry) throw new Error(`No vendored grammar for ${language} in grammars/manifest.json`);
  const bytes = readFileSync(`${dir}/${entry.file}`);
  const actual = createHash("sha256").update(bytes).digest("hex");
  if (actual !== entry.sha256)
    throw new Error(
      `Vendored grammar ${entry.file} does not match its manifest sha256 (expected ${entry.sha256}, got ${actual})`,
    );
  return bytes;
}

let initialized: Promise<void> | undefined;
const languages = new Map<string, Promise<Language>>();
/** The loaded grammar, cached per source; the runtime is initialised on first use. */
export async function loadGrammar(source: GrammarSource): Promise<Language> {
  await (initialized ??= Parser.init());
  const name = "builtin" in source ? source.builtin : source.vendored;
  const id = `${"builtin" in source ? "builtin" : "vendored"}:${name}`;
  let language = languages.get(id);
  if (!language) {
    language = (
      "builtin" in source
        ? Language.load(require.resolve(`@vscode/tree-sitter-wasm/wasm/tree-sitter-${name}.wasm`))
        : Language.load(readVendoredGrammar(name))
    ).catch((cause: unknown) => {
      languages.delete(id);
      throw new Error(
        `Cannot load ${name} WASM grammar; installed grammar/runtime ABI must be compatible`,
        { cause },
      );
    });
    languages.set(id, language);
  }
  return language;
}

/** Text of `queries/<dir>/<file>`. */
export const readQuery = (dir: string, file: string) =>
  readFileSync(packageFile(`queries/${dir}/${file}`), "utf8");

// A compiled query is bound to its grammar, so tsx and typescript each get their own.
const queries = new WeakMap<Language, Map<string, Query>>();
/** Compiled query, cached per language object and query file. */
export function compileQuery(language: Language, dir: string, file: string): Query {
  const forLanguage = queries.get(language) ?? new Map<string, Query>();
  queries.set(language, forLanguage);
  const id = `${dir}/${file}`;
  const cached = forLanguage.get(id);
  if (cached) return cached;
  const query = new Query(language, readQuery(dir, file));
  forLanguage.set(id, query);
  return query;
}
