import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { createRequire } from "node:module";
import { posix, resolve } from "node:path";
import { Parser, Language, type Node } from "web-tree-sitter";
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
export async function extract(
  root: string,
  roots = ["package.json", "packages", "apps", "prototypes/mvp"],
): Promise<Snapshot & ReturnType<typeof repository>> {
  root = resolve(root);
  const identity = repository(root);
  const { repo, commit, namespace } = identity;
  const nodes: Snapshot["nodes"] = [],
    edges: Snapshot["edges"] = [];
  // Refuse dirty checkouts rather than attributing uncommitted bytes to HEAD.
  if (git(root, ["status", "--porcelain", "--untracked-files=all", "--", ...roots]))
    throw new Error("Scan roots contain uncommitted changes; commit the snapshot before syncing");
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
  const tracked = execFileSync(
    "git",
    ["ls-tree", "-r", "--name-only", "-z", identity.commit, "--", ...roots],
    { cwd: root, encoding: "utf8" },
  )
    .split("\0")
    .filter(Boolean);
  for (const path of tracked) {
    if (
      path
        .split("/")
        .some((part) =>
          /^(node_modules|\.git|\.claude|dist|build|coverage|generated|data|vendor|\.next)$/.test(
            part,
          ),
        )
    )
      continue;
    if (
      (/\.[cm]?[jt]sx?$/.test(path) || posix.basename(path) === "package.json") &&
      !/\.d\.[cm]?ts$|\.min\.js$|\.generated\./.test(path)
    )
      files.push(path);
  }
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
    const text = execFileSync("git", ["show", `${identity.commit}:${path}`], {
      cwd: root,
      encoding: "utf8",
      maxBuffer: 10000000,
    });
    const file = add(path, "file", `File ${path}`, 1, text.split("\n").length, "", {
      sha256: createHash("sha256").update(text).digest("hex"),
    });
    edge("contains", ensureDir(posix.dirname(path)), file, path);
    if (posix.basename(path) === "package.json") {
      const manifest = JSON.parse(text) as Record<string, unknown>;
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
    const extension = /\.[^.]+$/.exec(path)?.[0] ?? "";
    const parser = await parserFor(extension);
    const tree = parser.parse(text);
    if (!tree) {
      parser.delete();
      throw new Error(`Parse failed: ${path}`);
    }
    try {
      if (tree.rootNode.hasError)
        throw new Error(`Syntax errors in ${path}; snapshot not submitted`);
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
  return { ...identity, nodes, edges };
}
