import { posix } from "node:path";
import type { Node } from "web-tree-sitter";
import type { LanguageAdapter } from "./types.js";

const SCRIPT_EXTENSIONS = [".luau", ".lua"];
const SCRIPT_KINDS = [".server", ".client", ""];
const FILE_SUFFIXES = SCRIPT_KINDS.flatMap((kind) => SCRIPT_EXTENSIONS.map((e) => kind + e));
const INIT_FILE = /^init(\.server|\.client)?\.luau?$/;

/** `local f = function` / `M.f = function`: the assigned name (single target only). */
function symbolName(node: Node): string | undefined {
  if (node.type !== "assignment_statement") return undefined;
  const targets = node.firstNamedChild;
  return targets?.type === "variable_list" && targets.namedChildCount === 1
    ? targets.firstNamedChild?.text
    : undefined;
}

/** Name of the table the chunk returns (`return M`), if it is a plain identifier. */
function returnedModule(chunk: Node): string | undefined {
  for (let i = chunk.namedChildCount - 1; i >= 0; i--) {
    const child = chunk.namedChild(i);
    if (child?.type === "return_statement") {
      const value = child.firstNamedChild?.firstNamedChild;
      return value?.type === "identifier" && child.firstNamedChild?.namedChildCount === 1
        ? value.text
        : undefined;
    }
  }
  return undefined;
}

/** Module members (`function M.f`, `function M:m`, `M.f = function`) of the returned table, and `export type`. */
function isExported(node: Node, name: string): boolean {
  if (node.type === "type_definition") return node.text.startsWith("export");
  const chunk = node.parent;
  if (chunk?.type !== "chunk") return false;
  const owner = /^([^.:]+)[.:]/.exec(name)?.[1];
  return owner !== undefined && owner === returnedModule(chunk);
}

// ---- Rojo: instance paths <-> repo files -------------------------------------------------------

interface RojoMap {
  fileToInstance: Map<string, string[]>;
  instanceToFile: Map<string, string>;
}
const rojoMaps = new WeakMap<ReadonlySet<string>, RojoMap>();
const instanceKey = (path: readonly string[]) => path.join("\0");

/** Instance name of a script file under a mapped folder, or undefined for non-script files. */
function scriptInstance(relative: string): string[] | undefined {
  const parts = relative.split("/");
  const base = parts.pop() ?? "";
  const suffix = FILE_SUFFIXES.find((s) => base.endsWith(s) && base.length > s.length);
  if (!suffix) return undefined;
  return INIT_FILE.test(base) ? parts : [...parts, base.slice(0, -suffix.length)];
}

function rojoMap(files: ReadonlySet<string>, read: (path: string) => string | undefined): RojoMap {
  const cached = rojoMaps.get(files);
  if (cached) return cached;
  const map: RojoMap = { fileToInstance: new Map(), instanceToFile: new Map() };
  const mapFile = (file: string, instance: string[]) => {
    if (!map.instanceToFile.has(instanceKey(instance))) {
      map.instanceToFile.set(instanceKey(instance), file);
      map.fileToInstance.set(file, instance);
    }
  };
  const walk = (node: unknown, instance: string[]) => {
    if (typeof node !== "object" || !node) return;
    const entries = Object.entries(node as Record<string, unknown>);
    const target = (node as Record<string, unknown>)["$path"];
    const path =
      typeof target === "string" ? posix.normalize(target.replace(/\\/g, "/")) : undefined;
    if (path !== undefined) {
      if (files.has(path)) mapFile(path, instance);
      else
        for (const file of files)
          if (file.startsWith(`${path}/`)) {
            const inner = scriptInstance(file.slice(path.length + 1));
            if (inner) mapFile(file, [...instance, ...inner]);
          }
    }
    for (const [name, child] of entries)
      if (!name.startsWith("$")) walk(child, [...instance, name]);
  };
  const projects = [...files]
    .filter((f) => !f.includes("/") && f.endsWith(".project.json"))
    .sort(
      (a, b) =>
        Number(b === "default.project.json") - Number(a === "default.project.json") ||
        a.localeCompare(b),
    );
  for (const project of projects) {
    try {
      walk((JSON.parse(read(project) ?? "") as { tree?: unknown }).tree, []);
    } catch {
      // A malformed project file maps nothing.
    }
  }
  rojoMaps.set(files, map);
  return map;
}

/** Top-level `local X = <expression>` lines; later resolved when X is used as a require base. */
function aliases(text: string): Map<string, string> {
  const found = new Map<string, string>();
  for (const m of text.matchAll(
    /^local\s+([A-Za-z_]\w*)\s*(?::[^=\n]+)?=\s*([^\n]+?)\s*;?\s*(?:--.*)?$/gm,
  ))
    if (m[1] && m[2]) found.set(m[1], m[2]);
  return found;
}

const STEP =
  /^(?:\.\s*([A-Za-z_]\w*)|:\s*(?:GetService|WaitForChild|FindFirstChild)\s*\(\s*(["'])(.*?)\2\s*(?:,[^()]*)?\)|\[\s*(["'])(.*?)\4\s*\])/;

/** Instance path of a simple expression: game/script/alias followed by .Name, :GetService(..) etc. */
function instancePath(
  expression: string,
  fromPath: string,
  map: RojoMap,
  aliasOf: Map<string, string>,
  depth = 0,
): string[] | undefined {
  const base = /^\s*([A-Za-z_]\w*)/.exec(expression);
  if (!base?.[1] || depth > 5) return undefined;
  let rest = expression.slice(base[0].length);
  let path: string[] | undefined;
  if (base[1] === "game") path = [];
  else if (base[1] === "script") path = map.fileToInstance.get(fromPath);
  else {
    const alias = aliasOf.get(base[1]);
    path = alias === undefined ? undefined : instancePath(alias, fromPath, map, aliasOf, depth + 1);
  }
  for (rest = rest.trimStart(); path && rest; rest = rest.trimStart()) {
    const step = STEP.exec(rest);
    if (!step) return undefined;
    const name = step[1] ?? step[3] ?? step[5];
    if (name === undefined) return undefined;
    if (step[1] === "Parent") {
      if (!path.length) return undefined;
      path = path.slice(0, -1);
    } else path = [...path, name];
    rest = rest.slice(step[0].length);
  }
  return path;
}

// ---- string requires ---------------------------------------------------------------------------

function resolveString(
  spec: string,
  fromPath: string,
  files: ReadonlySet<string>,
  rootFirst: boolean,
) {
  const dir = posix.dirname(fromPath);
  const base = posix.basename(fromPath);
  const own = INIT_FILE.test(base)
    ? dir
    : posix.join(dir, base.replace(/(\.(server|client))?\.luau?$/, ""));
  const relative = spec.startsWith("@self/")
    ? [posix.join(own, spec.slice(6))]
    : spec.startsWith("./") || spec.startsWith("../")
      ? [posix.join(dir, spec)]
      : [];
  // `a.b` (Lua module path) is relative to the repository root; `a/b` or `a` to the requiring file.
  const bare = spec.includes("/") ? spec : spec.replace(/\./g, "/");
  const targets = relative.length
    ? relative
    : rootFirst
      ? [bare, posix.join(dir, bare)]
      : [posix.join(dir, spec), bare];
  for (const target of targets.map((t) => posix.normalize(t))) {
    for (const candidate of [
      target,
      ...SCRIPT_EXTENSIONS.map((e) => target + e),
      ...SCRIPT_EXTENSIONS.map((e) => `${target}/init${e}`),
    ])
      if (files.has(candidate) && SCRIPT_EXTENSIONS.some((e) => candidate.endsWith(e)))
        return candidate;
  }
  return undefined;
}

const resolveImport =
  (rootFirst: boolean): NonNullable<LanguageAdapter["resolveImport"]> =>
  (source, fromPath, files, read) => {
    const quoted = /^(["'])([^"'\\]*)\1$/.exec(source.trim());
    if (quoted?.[2] !== undefined) return resolveString(quoted[2], fromPath, files, rootFirst);
    const map = rojoMap(files, read);
    const path = instancePath(source, fromPath, map, aliases(read(fromPath) ?? ""));
    return path && map.instanceToFile.get(instanceKey(path));
  };

const adapter = (grammar: string, rootFirst: boolean): LanguageAdapter => ({
  grammar: { vendored: grammar },
  queries: grammar,
  resolveImport: resolveImport(rootFirst),
  symbolName,
  isExported,
});

export const luaAdapters: Record<string, LanguageAdapter> = {
  luau: adapter("luau", false),
  lua: adapter("lua", true),
};
