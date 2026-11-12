import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { posix, resolve } from "node:path";
import { Parser, Language, type Node } from "web-tree-sitter";
import { globMatcher, languageOf, parsedLanguages } from "./languages.js";
import type { Location, Snapshot } from "./model.js";

const require = createRequire(import.meta.url);
const git = (root: string, args: string[]) =>
  execFileSync("git", args, { cwd: root, encoding: "utf8" }).trim();
export function repository(root: string) {
  root = resolve(root);
  const commit = git(root, ["rev-parse", "HEAD"]);
  if (!/^[a-f0-9]{40}$/.test(commit)) throw new Error("Invalid repository commit");
  let repo: string;
  try {
    repo = git(root, ["remote", "get-url", "origin"]);
  } catch {
    repo = "";
  }
  // Strip credentials before persisting identities or provenance.
  if (repo.includes("://")) {
    const url = new URL(repo);
    url.username = "";
    url.password = "";
    url.search = "";
    url.hash = "";
    repo = url.toString();
  }
  repo ||= `local:${git(root, ["rev-parse", "--path-format=absolute", "--git-common-dir"]).replace(/\\/g, "/")}`;
  const namespace = `code:${createHash("sha256").update(repo).digest("hex").slice(0, 32)}`;
  return { repo, commit, namespace };
}
let initialized: Promise<void> | undefined;
export async function parserFor(extension: string) {
  await (initialized ??= Parser.init());
  const grammar =
    extension === ".tsx"
      ? "tsx"
      : [".ts", ".cts", ".mts"].includes(extension)
        ? "typescript"
        : "javascript";
  const parser = new Parser();
  try {
    parser.setLanguage(
      await Language.load(
        require.resolve(`@vscode/tree-sitter-wasm/wasm/tree-sitter-${grammar}.wasm`),
      ),
    );
  } catch (cause) {
    parser.delete();
    throw new Error(
      `Cannot load ${grammar} WASM grammar; installed grammar/runtime ABI must be compatible`,
      { cause },
    );
  }
  return parser;
}
const symbolTypes = new Set([
  "function_declaration",
  "generator_function_declaration",
  "class_declaration",
  "abstract_class_declaration",
  "interface_declaration",
  "type_alias_declaration",
  "enum_declaration",
  "method_definition",
  "method_signature",
]);
function sourceSnippet(text: string): string {
  if (Buffer.byteLength(text) <= 7800) return text;
  let bytes = 0,
    result = "";
  for (const character of text) {
    const size = Buffer.byteLength(character);
    if (bytes + size > 7800) break;
    bytes += size;
    result += character;
  }
  return result;
}
/** `.cboard.json` `code` block: globs relative to the repository root. */
export interface CodeConfig {
  include?: string[];
  exclude?: string[];
  maxFileBytes?: number;
}
export const SKIP_REASONS = [
  "unknown-language",
  "binary",
  "minified",
  "generated",
  "vendored",
  "too-large",
  "excluded-dir",
  "excluded-glob",
] as const;
export type SkipReason = (typeof SKIP_REASONS)[number];
export interface Summary {
  files: Record<string, number>;
  symbols: number;
  edges: number;
  skipped: Record<SkipReason, number>;
  parseErrors: string[];
  /** The working tree had uncommitted changes; they were not synced (HEAD was read). */
  dirty: boolean;
}
export const DEFAULT_MAX_FILE_BYTES = 1_000_000;
const EXCLUDED_DIRS = new Set([
  "node_modules",
  ".git",
  ".claude",
  "vendor",
  "dist",
  "build",
  "target",
  "coverage",
  ".next",
  ".venv",
  "venv",
  "__pycache__",
  "bin",
  "obj",
  "generated",
]);
const MAX_LINE_CHARS = 10_000;

/** The optional `code` block of the repository's `.cboard.json`; malformed values are ignored. */
export function codeConfig(root: string): CodeConfig {
  let parsed: unknown;
  try {
    parsed = JSON.parse(readFileSync(resolve(root, ".cboard.json"), "utf8"));
  } catch {
    return {};
  }
  const found: unknown = (parsed as { code?: unknown } | null)?.code;
  if (typeof found !== "object" || !found) return {};
  const code = found as Record<string, unknown>;
  const globs = (value: unknown) =>
    Array.isArray(value) ? value.filter((v): v is string => typeof v === "string") : undefined;
  const config: CodeConfig = {};
  const include = globs(code.include),
    exclude = globs(code.exclude);
  if (include) config.include = include;
  if (exclude) config.exclude = exclude;
  if (typeof code.maxFileBytes === "number" && code.maxFileBytes > 0)
    config.maxFileBytes = code.maxFileBytes;
  return config;
}

/**
 * `.gitattributes` at the repository root only (no nested files, macro attributes or quoted
 * patterns). Supports `linguist-generated` and `linguist-vendored` set, `=true`, unset (`-attr`,
 * `!attr`) or `=false`; the last matching line wins. Patterns use the tiny glob in languages.ts.
 */
function attributeRules(text: string) {
  const rules: { match: (path: string) => boolean; attrs: string[] }[] = [];
  for (const line of text.split(/\r?\n/)) {
    const [pattern, ...attrs] = line.trim().split(/\s+/);
    if (pattern && !pattern.startsWith("#")) rules.push({ match: globMatcher(pattern), attrs });
  }
  return (path: string, attr: string) => {
    let value = false;
    for (const rule of rules)
      if (rule.match(path))
        for (const a of rule.attrs) {
          if (a === attr || a === `${attr}=true`) value = true;
          else if (a === `-${attr}` || a === `!${attr}` || a === `${attr}=false`) value = false;
        }
    return value;
  };
}

/** Reads blobs in one `git cat-file --batch` process; returns contents in request order. */
function readBlobs(root: string, shas: string[]): Buffer[] {
  if (!shas.length) return [];
  const out = execFileSync("git", ["cat-file", "--batch"], {
    cwd: root,
    input: shas.join("\n") + "\n",
    maxBuffer: Infinity,
  });
  const blobs: Buffer[] = [];
  let offset = 0;
  for (const sha of shas) {
    const end = out.indexOf(10, offset);
    const [, type, size] = out.subarray(offset, end).toString("latin1").split(" ");
    if (type !== "blob" || size === undefined) throw new Error(`Cannot read blob ${sha}`);
    blobs.push(out.subarray(end + 1, end + 1 + Number(size)));
    offset = end + 1 + Number(size) + 1;
  }
  return blobs;
}

/**
 * Reads the committed HEAD tree of the whole repository (or `roots`). A dirty working tree is
 * not an error: HEAD is read and `summary.dirty` says so. Language adapters other than TS/JS
 * are out of scope here: other languages get file nodes only.
 */
export async function extract(
  root: string,
  roots: string[] = [],
  options: CodeConfig = {},
): Promise<Snapshot & ReturnType<typeof repository> & { summary: Summary }> {
  root = resolve(root);
  const identity = repository(root);
  const { repo, commit, namespace } = identity;
  const nodes: Snapshot["nodes"] = [],
    edges: Snapshot["edges"] = [];
  const dirty =
    git(root, [
      "status",
      "--porcelain",
      "--untracked-files=all",
      ...(roots.length ? ["--", ...roots] : []),
    ]) !== "";
  const summary: Summary = {
    files: {},
    symbols: 0,
    edges: 0,
    skipped: Object.fromEntries(SKIP_REASONS.map((r) => [r, 0])) as Record<SkipReason, number>,
    parseErrors: [],
    dirty,
  };
  const key = (path: string, symbol = "") => `${namespace}:${path}${symbol ? `#${symbol}` : ""}`;
  const provenance = (path: string, startLine = 1, endLine = startLine): Location[] => [
    { kind: "repo", repo, commit, path, startLine, endLine },
  ];
  const add = (
    path: string,
    type: string,
    title: string,
    start = 1,
    end = start,
    symbol = "",
    properties: Record<string, unknown> = {},
  ) => {
    const clientKey = key(path, symbol);
    // Qualified paths plus a stable suffix distinguish punctuation-normalized paths
    // and identical layouts in different repository roots.
    title = `${title} [${createHash("sha256").update(clientKey).digest("hex").slice(0, 16)}]`;
    if (clientKey.length > 1024 || title.length > 300)
      throw new Error(`Repository identity exceeds graph limits: ${path}`);
    nodes.push({
      clientKey,
      namespace,
      type,
      title,
      body: "",
      properties,
      provenance: provenance(path, start, end),
      derivation: "extracted",
    });
    return clientKey;
  };
  const edge = (type: string, from: string, to: string, path: string, line = 1) =>
    edges.push({
      type,
      from,
      to,
      provenance: provenance(path, line),
      derivation: "extracted",
      properties: {},
    });
  const repoKey = add(".", "repository", `Repository ${repo}`);
  const files: string[] = [];
  const directories = new Map<string, string>([[".", repoKey]]);
  const ensureDir = (path: string): string => {
    const old = directories.get(path);
    if (old) return old;
    const parent = ensureDir(posix.dirname(path));
    const id = add(path, "module", `Module ${path}`);
    directories.set(path, id);
    edge("contains", parent, id, path);
    return id;
  };
  for (const rootPath of roots)
    if (posix.isAbsolute(rootPath) || rootPath.split(/[\\/]/).includes(".."))
      throw new Error("Scan roots must be repository relative");
  // `-l` gives each blob's size so oversized files are skipped without reading them.
  const tracked = execFileSync(
    "git",
    ["ls-tree", "-r", "-l", "-z", identity.commit, ...(roots.length ? ["--", ...roots] : [])],
    { cwd: root, encoding: "utf8", maxBuffer: Infinity },
  )
    .split("\0")
    .filter(Boolean)
    .flatMap((entry) => {
      const tab = entry.indexOf("\t");
      const [mode, type, sha, size] = entry.slice(0, tab).split(/\s+/);
      // Skip submodules (commit entries) and symlinks.
      return type === "blob" && mode !== "120000" && sha
        ? [{ path: entry.slice(tab + 1), sha, size: Number(size) }]
        : [];
    });
  let attribute: (path: string, attr: string) => boolean = () => false;
  const attributes = tracked.find((entry) => entry.path === ".gitattributes");
  if (attributes)
    attribute = attributeRules(readBlobs(root, [attributes.sha])[0]?.toString("utf8") ?? "");
  const maxBytes = options.maxFileBytes ?? DEFAULT_MAX_FILE_BYTES;
  const includes = (options.include ?? []).map(globMatcher);
  const excludes = (options.exclude ?? []).map(globMatcher);
  const skip = (reason: SkipReason) => {
    summary.skipped[reason]++;
  };
  const candidates: { path: string; sha: string; size: number }[] = [];
  for (const entry of tracked) {
    const { path } = entry;
    if (
      path
        .split("/")
        .slice(0, -1)
        .some((part) => EXCLUDED_DIRS.has(part))
    )
      skip("excluded-dir");
    else if ((includes.length && !includes.some((m) => m(path))) || excludes.some((m) => m(path)))
      skip("excluded-glob");
    else if (
      /\.d\.[cm]?ts$|\.generated\.|\.g\.dart$/.test(path) ||
      attribute(path, "linguist-generated")
    )
      skip("generated");
    else if (attribute(path, "linguist-vendored")) skip("vendored");
    else if (/\.min\./.test(posix.basename(path))) skip("minified");
    else if (entry.size > maxBytes) skip("too-large");
    else candidates.push(entry);
  }
  const contents = readBlobs(
    root,
    candidates.map((c) => c.sha),
  );
  const decoder = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });
  const loaded = new Map<
    string,
    { text: string; bytes: number; sha256: string; language: string }
  >();
  candidates.forEach(({ path }, index) => {
    const buffer = contents[index] ?? Buffer.alloc(0);
    let text: string;
    try {
      if (buffer.includes(0)) throw new Error("NUL");
      text = decoder.decode(buffer);
    } catch {
      skip("binary");
      return;
    }
    const language = languageOf(path, text.slice(0, 200));
    if (!language) {
      skip("unknown-language");
      return;
    }
    if (text.split("\n").some((line) => line.length > MAX_LINE_CHARS)) {
      skip("minified");
      return;
    }
    files.push(path);
    loaded.set(path, {
      text,
      bytes: buffer.length,
      sha256: createHash("sha256").update(buffer).digest("hex"),
      language,
    });
  });
  const imports: { from: string; source: string; path: string; line: number }[] = [];
  const uses: {
    from: string;
    name: string;
    scope: string[];
    path: string;
    line: number;
    type: string;
  }[] = [];
  const symbols = new Map<string, string>();
  for (const path of files) {
    const info = loaded.get(path);
    if (!info) continue;
    const { text, bytes, sha256, language } = info;
    summary.files[language] = (summary.files[language] ?? 0) + 1;
    const fileProperties: Record<string, unknown> = {
      language,
      sha256,
      bytes,
      lines: text === "" ? 0 : text.split("\n").length - (text.endsWith("\n") ? 1 : 0),
    };
    const file = add(path, "file", `File ${path}`, 1, text.split("\n").length, "", fileProperties);
    edge("contains", ensureDir(posix.dirname(path)), file, path);
    if (posix.basename(path) === "package.json") {
      let manifest: Record<string, unknown>;
      try {
        manifest = JSON.parse(text) as Record<string, unknown>;
      } catch {
        // Same policy as syntax errors below: keep the file node, flag it, carry on.
        fileProperties.parseError = true;
        summary.parseErrors.push(path);
        continue;
      }
      const config = add(
        path,
        "config",
        `Package configuration ${path}`,
        1,
        text.split("\n").length,
        "manifest",
        { manifest },
      );
      edge("contains", file, config, path);
      for (const section of [
        "dependencies",
        "devDependencies",
        "peerDependencies",
        "optionalDependencies",
      ]) {
        for (const [name, version] of Object.entries(
          (manifest[section] ?? {}) as Record<string, unknown>,
        ).sort()) {
          const dependency = add(
            path,
            "dependency",
            `${path} ${section} ${name}`,
            1,
            1,
            `${section}:${name}`,
            { name, version, section },
          );
          edge("depends_on", config, dependency, path);
        }
      }
      continue;
    }
    // Other languages get file nodes only until language adapters exist.
    if (!parsedLanguages.has(language)) continue;
    const extension = /\.[^.]+$/.exec(path)?.[0] ?? "";
    const parser = await parserFor(extension);
    const tree = parser.parse(text);
    if (!tree) {
      parser.delete();
      throw new Error(`Parse failed: ${path}`);
    }
    try {
      // A file with syntax errors keeps its file node, flagged parseError, with no symbols or
      // imports (a partial tree would give misleading declarations); the sync carries on and the
      // summary lists the file.
      if (tree.rootNode.hasError) {
        fileProperties.parseError = true;
        summary.parseErrors.push(path);
        continue;
      }
      const visit = (node: Node, scope: string[], parent: string, exported = false) => {
        const isExport = exported || node.type === "export_statement";
        const functionVariable =
          node.type === "variable_declarator" &&
          ["arrow_function", "function_expression", "generator_function"].includes(
            node.childForFieldName("value")?.type ?? "",
          );
        if (symbolTypes.has(node.type) || functionVariable) {
          const name =
            node.childForFieldName("name")?.text ??
            (node.parent?.type === "export_statement" ? "default" : undefined);
          if (name) {
            const qualified = [...scope, name];
            const symbol = qualified.join(".");
            // Overload declarations share an identity; retain one entity with all declaration ranges.
            const old = nodes.find((n) => n.clientKey === key(path, symbol));
            if (old) {
              const first = old.provenance[0];
              if (first) first.endLine = node.endPosition.row + 1;
              old.properties.sha256 = createHash("sha256")
                .update(String(old.properties.sha256) + node.text)
                .digest("hex");
              old.body = sourceSnippet(old.body + "\n" + node.text);
              old.properties.bodyTruncated = Buffer.byteLength(old.body + "\n" + node.text) > 7800;
              node.namedChildren.forEach((child: Node) => {
                visit(child, qualified, old.clientKey, false);
              });
              return;
            }
            const id = add(
              path,
              "symbol",
              `${path}#${symbol}`,
              node.startPosition.row + 1,
              node.endPosition.row + 1,
              symbol,
              {
                kind: functionVariable ? "function" : node.type,
                exported: isExport,
                sha256: createHash("sha256").update(node.text).digest("hex"),
              },
            );
            const symbolNode = nodes.at(-1);
            if (symbolNode) {
              symbolNode.body = sourceSnippet(node.text);
              symbolNode.properties.bodyTruncated = Buffer.byteLength(node.text) > 7800;
            }
            symbols.set(`${path}#${symbol}`, id);
            edge("contains", parent, id, path, node.startPosition.row + 1);
            node.namedChildren.forEach((child: Node) => {
              visit(child, qualified, id, false);
            });
            return;
          }
        }
        if (node.type === "import_statement" || node.type === "export_statement") {
          const source = node.childForFieldName("source");
          if (source)
            imports.push({
              from: file,
              source: source.text.slice(1, -1),
              path,
              line: node.startPosition.row + 1,
            });
        }
        if (parent !== file && node.type === "call_expression") {
          const target = node.childForFieldName("function");
          if (target?.type === "identifier")
            uses.push({
              from: parent,
              name: target.text,
              scope,
              path,
              line: node.startPosition.row + 1,
              type: "calls",
            });
        }
        if (
          parent !== file &&
          node.type === "type_identifier" &&
          node.parent?.childForFieldName("name")?.id !== node.id
        )
          uses.push({
            from: parent,
            name: node.text,
            scope,
            path,
            line: node.startPosition.row + 1,
            type: "references",
          });
        if (parent !== file && node.type === "implements_clause")
          for (const target of node.namedChildren)
            if (target.type === "type_identifier")
              uses.push({
                from: parent,
                name: target.text,
                scope,
                path,
                line: node.startPosition.row + 1,
                type: "implements",
              });
        node.namedChildren.forEach((child: Node) => {
          visit(child, scope, parent, isExport);
        });
      };
      visit(tree.rootNode, [], file);
    } finally {
      tree.delete();
      parser.delete();
    }
  }
  const seenUses = new Set<string>();
  for (const use of uses) {
    let target: string | undefined;
    for (let depth = use.scope.length; depth >= 0 && !target; depth--)
      target = symbols.get(`${use.path}#${[...use.scope.slice(0, depth), use.name].join(".")}`);
    const signature = JSON.stringify([use.type, use.from, target]);
    if (target && target !== use.from && !seenUses.has(signature)) {
      seenUses.add(signature);
      edges.push({
        type: use.type,
        from: use.from,
        to: target,
        provenance: provenance(use.path, use.line),
        derivation: "inferred",
        properties: { resolution: "same-file lexical name heuristic" },
      });
    }
  }
  const fileSet = new Set(files);
  for (const item of imports) {
    if (!item.source.startsWith(".")) continue;
    const target = posix.normalize(posix.join(posix.dirname(item.path), item.source));
    const candidates = [
      target,
      ...[".ts", ".tsx", ".js", ".jsx", "/index.ts", "/index.tsx", "/index.js", "/index.jsx"].map(
        (ext) => target + ext,
      ),
      ...(/\.js$/.test(target)
        ? [target.replace(/\.js$/, ".ts"), target.replace(/\.js$/, ".tsx")]
        : []),
    ].filter((p) => fileSet.has(p));
    if (new Set(candidates).size === 1)
      edge("imports", item.from, key(candidates[0] ?? ""), item.path, item.line);
  }
  summary.symbols = nodes.filter((n) => n.type === "symbol").length;
  summary.edges = edges.length;
  return { ...identity, nodes, edges, summary };
}
