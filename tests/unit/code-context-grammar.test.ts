import { describe, it, expect } from "vitest";
import { createHash } from "node:crypto";
import { copyFileSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { Language, Parser } from "web-tree-sitter";
import {
  readVendoredGrammar,
  type GrammarManifest,
} from "../../packages/code-context/src/adapters/grammar.js";

const require = createRequire(import.meta.url);

describe("vendored grammar loader", () => {
  const setup = () => {
    const dir = mkdtempSync(join(tmpdir(), "cboard-grammar-"));
    // A real wasm stands in for a vendored grammar.
    copyFileSync(
      require.resolve("@vscode/tree-sitter-wasm/wasm/tree-sitter-javascript.wasm"),
      join(dir, "fake.wasm"),
    );
    const sha256 = createHash("sha256")
      .update(readFileSync(join(dir, "fake.wasm")))
      .digest("hex");
    const manifest: GrammarManifest = {
      grammars: {
        fake: { file: "fake.wasm", source: "test", version: "0", sha256, licence: "MIT" },
      },
    };
    writeFileSync(join(dir, "manifest.json"), JSON.stringify(manifest));
    return { dir, manifest };
  };

  it("returns the bytes of a file whose sha256 matches the manifest, and they load", async () => {
    const { dir, manifest } = setup();
    try {
      const bytes = readVendoredGrammar("fake", dir, manifest);
      await Parser.init();
      const parser = new Parser();
      parser.setLanguage(await Language.load(bytes));
      expect(parser.parse("const a = 1;")?.rootNode.hasError).toBe(false);
      parser.delete();
      // The manifest is read from the folder when none is passed.
      expect(readVendoredGrammar("fake", dir).equals(bytes)).toBe(true);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("refuses a file that does not match its sha256", () => {
    const { dir, manifest } = setup();
    try {
      writeFileSync(join(dir, "fake.wasm"), "tampered");
      expect(() => readVendoredGrammar("fake", dir, manifest)).toThrow(/sha256/);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("refuses a language missing from the manifest", () => {
    const { dir, manifest } = setup();
    try {
      expect(() => readVendoredGrammar("nope", dir, manifest)).toThrow(/No vendored grammar/);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });
});
