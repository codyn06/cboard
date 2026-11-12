/** File extension (lower case, with dot) to language name. */
const byExtension: Record<string, string> = {
  ".ts": "typescript",
  ".mts": "typescript",
  ".cts": "typescript",
  ".tsx": "tsx",
  ".js": "javascript",
  ".mjs": "javascript",
  ".cjs": "javascript",
  ".jsx": "jsx",
  ".py": "python",
  ".go": "go",
  ".rs": "rust",
  ".java": "java",
  ".kt": "kotlin",
  ".kts": "kotlin",
  ".swift": "swift",
  ".cs": "csharp",
  ".c": "c",
  ".h": "c",
  ".cpp": "cpp",
  ".cc": "cpp",
  ".cxx": "cpp",
  ".hpp": "cpp",
  ".hh": "cpp",
  ".rb": "ruby",
  ".php": "php",
  ".sh": "shell",
  ".bash": "shell",
  ".zsh": "shell",
  ".ps1": "powershell",
  ".lua": "lua",
  ".luau": "luau",
  ".sql": "sql",
  ".html": "html",
  ".htm": "html",
  ".css": "css",
  ".scss": "scss",
  ".json": "json",
  ".jsonc": "json",
  ".yaml": "yaml",
  ".yml": "yaml",
  ".toml": "toml",
  ".md": "markdown",
  ".mdx": "mdx",
  ".xml": "xml",
  ".vue": "vue",
  ".svelte": "svelte",
  ".dart": "dart",
  ".scala": "scala",
  ".ex": "elixir",
  ".exs": "elixir",
  ".erl": "erlang",
  ".hs": "haskell",
  ".ml": "ocaml",
  ".r": "r",
  ".jl": "julia",
  ".zig": "zig",
  ".nim": "nim",
  ".gd": "gdscript",
  ".tf": "terraform",
};
const byFilename: Record<string, string> = { Dockerfile: "dockerfile", Makefile: "make" };
const byInterpreter: Record<string, string> = {
  node: "javascript",
  deno: "typescript",
  bash: "shell",
  sh: "shell",
  zsh: "shell",
  python: "python",
  ruby: "ruby",
  php: "php",
  lua: "lua",
  luau: "luau",
  pwsh: "powershell",
};
/** Languages the TS/JS grammar parses for symbols and imports. */
export const parsedLanguages = new Set(["typescript", "tsx", "javascript", "jsx"]);

/** Language for a path; `head` (the file's first bytes as text) is used for shebangs of extensionless scripts. */
export function languageOf(path: string, head = ""): string | undefined {
  const name = path.slice(path.lastIndexOf("/") + 1);
  const dot = name.lastIndexOf(".");
  if (dot > 0) return byExtension[name.slice(dot).toLowerCase()];
  if (byFilename[name]) return byFilename[name];
  if (dot === -1 && head.startsWith("#!")) {
    const words = (head.split(/\r?\n/, 1)[0] ?? "").slice(2).trim().split(/\s+/);
    const program = (words[0] ?? "").split("/").pop();
    const interpreter =
      program === "env" ? words.find((w, i) => i > 0 && !w.startsWith("-")) : program;
    // python3 and python3.12 map to python
    return interpreter ? byInterpreter[interpreter.replace(/[\d.]+$/, "")] : undefined;
  }
  return undefined;
}

/**
 * Tiny glob: `**` any depth, `*` within a segment, `?` one character. A pattern without a slash
 * matches the base name at any depth; a trailing slash means a directory prefix.
 */
export function globMatcher(pattern: string): (path: string) => boolean {
  let glob = pattern.replace(/^\.?\//, "");
  const anchored = glob.slice(0, -1).includes("/");
  if (glob.endsWith("/")) glob += "**";
  let source = "";
  for (let i = 0; i < glob.length; i++) {
    const c = glob[i] ?? "";
    if (c === "*" && glob[i + 1] === "*") {
      if (glob[i + 2] === "/") {
        source += "(?:.*/)?";
        i += 2;
      } else {
        source += ".*";
        i += 1;
      }
    } else if (c === "*") source += "[^/]*";
    else if (c === "?") source += "[^/]";
    else source += c.replace(/[.+^${}()|[\]\\]/g, "\\$&");
  }
  const re = new RegExp(`^${source}$`);
  const dirPrefix = pattern.endsWith("/") && !anchored;
  return (path) => re.test(anchored ? path : dirPrefix ? path : (path.split("/").pop() ?? path));
}
