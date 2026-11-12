import { bashAdapter } from "./bash.js";
import { cFamilyAdapters } from "./c-family.js";
import { kotlinAdapter } from "./kotlin.js";
import { phpAdapter } from "./php.js";
import { rubyAdapter } from "./ruby.js";
import { swiftAdapter } from "./swift.js";
import type { LanguageAdapter } from "./types.js";

/** C, C++, Ruby, PHP, shell (language name "shell"), Kotlin and Swift. */
export const extraAdapters: Record<string, LanguageAdapter> = {
  ...cFamilyAdapters,
  ruby: rubyAdapter,
  php: phpAdapter,
  shell: bashAdapter,
  kotlin: kotlinAdapter,
  swift: swiftAdapter,
};
