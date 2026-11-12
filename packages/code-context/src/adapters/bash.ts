import { posix } from "node:path";
import type { LanguageAdapter } from "./types.js";

/** `source x` / `. x`: next to the sourcing script, then from the repository root. Variables do not resolve. */
const resolveImport: NonNullable<LanguageAdapter["resolveImport"]> = (source, fromPath, files) => {
  if (/[$`*?~]/.test(source)) return undefined;
  return [posix.join(posix.dirname(fromPath), source), posix.normalize(source)].find((candidate) =>
    files.has(candidate),
  );
};

// Every shell function is visible to whoever sources the file.
export const bashAdapter: LanguageAdapter = {
  grammar: { builtin: "bash" },
  queries: "bash",
  isExported: () => true,
  resolveImport,
};
