/* eslint-disable @typescript-eslint/no-non-null-assertion -- Fixture paths are known to exist. */
import { describe, it, expect } from "vitest";
import { mkdtempSync, mkdirSync, writeFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { execFileSync } from "node:child_process";
import { extract, codeConfig } from "../../packages/code-context/src/extract.js";
import type { NodeInput } from "../../packages/code-context/src/model.js";

const commitAll = (root: string) => {
  execFileSync("git", ["add", "-A"], { cwd: root, stdio: "ignore" });
  execFileSync(
    "git",
    ["-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-m", "fx"],
    { cwd: root, stdio: "ignore" },
  );
};
const fixture = (files: Record<string, string | Buffer>) => {
  const root = mkdtempSync(join(tmpdir(), "cboard-files-fixture-"));
  execFileSync("git", ["init"], { cwd: root, stdio: "ignore" });
  for (const [path, content] of Object.entries(files)) {
    mkdirSync(dirname(join(root, path)), { recursive: true });
    writeFileSync(join(root, path), content);
  }
  commitAll(root);
  return root;
};
const fileNodes = (nodes: NodeInput[]) =>
  Object.fromEntries(nodes.filter((n) => n.type === "file").map((n) => [n.provenance[0]!.path, n]));
const files: Record<string, string | Buffer> = {
  "src/shared/Greeting.luau": "local G = {}\nfunction G.hi() end\nreturn G\n",
  "tools/run.py": "def main():\n    pass\n",
  "cmd/main.go": "package main\nfunc main() {}\n",
  "README.md": "# Title\n",
  "notes.weird": "unknown extension",
  "assets/blob.lua": Buffer.from([0x6c, 0, 0x6f]),
  "web/app.min.js": "var a=1;",
  "web/bundle.js": "var a=" + "1+".repeat(6000) + "1;",
  "gen/api.go": "package gen\n",
  ".gitattributes": "gen/*.go linguist-generated\nthird/** linguist-vendored=true\n",
  "third/lib.py": "x = 1\n",
  "vendor/dep.go": "package dep\n",
  "huge.json": '{"a":"' + "x".repeat(30000) + '"}',
  "src/ok.ts": "export function good() { return 1; }\n",
  "src/bad.ts": "export function broken( {{{\n",
  "build.sh": "#!/usr/bin/env bash\necho hi\n",
};
const cleanup = (root: string) => {
  rmSync(root, { recursive: true, force: true });
};

describe("whole-repository file nodes", () => {
  it("creates file nodes per language and counts skipped files by reason", async () => {
    const root = fixture(files);
    try {
      const result = await extract(root, [], { maxFileBytes: 20000 });
      const byPath = fileNodes(result.nodes);
      const language = (p: string) => byPath[p]?.properties.language;
      expect(language("src/shared/Greeting.luau")).toBe("luau");
      expect(language("tools/run.py")).toBe("python");
      expect(language("cmd/main.go")).toBe("go");
      expect(language("README.md")).toBe("markdown");
      expect(language("build.sh")).toBe("shell");
      expect(language("src/ok.ts")).toBe("typescript");
      expect(byPath["src/shared/Greeting.luau"]!.properties).toMatchObject({
        bytes: 42,
        lines: 3,
        sha256: expect.stringMatching(/^[a-f0-9]{64}$/) as string,
      });
      for (const skipped of [
        "notes.weird",
        "assets/blob.lua",
        "web/app.min.js",
        "web/bundle.js",
        "gen/api.go",
        "third/lib.py",
        "vendor/dep.go",
        "huge.json",
      ])
        expect(byPath[skipped], skipped).toBeUndefined();
      expect(result.summary.skipped).toEqual({
        "unknown-language": 2,
        binary: 1,
        minified: 2,
        generated: 1,
        vendored: 1,
        "too-large": 1,
        "excluded-dir": 1,
        "excluded-glob": 0,
      });
      expect(result.summary.files).toMatchObject({ luau: 1, python: 1, go: 1, markdown: 1 });
      expect(result.summary.dirty).toBe(false);
      expect(result.summary.edges).toBe(result.edges.length);
    } finally {
      cleanup(root);
    }
  });
  it("keeps a file with a syntax error flagged parseError and still extracts other symbols", async () => {
    const root = fixture(files);
    try {
      const result = await extract(root);
      expect(fileNodes(result.nodes)["src/bad.ts"]?.properties.parseError).toBe(true);
      expect(result.summary.parseErrors).toEqual(["src/bad.ts"]);
      expect(result.nodes.some((n) => n.title.includes("src/bad.ts#"))).toBe(false);
      const good = result.nodes.find((n) => n.title.includes("src/ok.ts#good"));
      expect(good?.properties).toMatchObject({ kind: "function_declaration", exported: true });
      // tools/run.py is parsed by the Python adapter, so count only the src/ symbols here.
      expect(
        result.nodes.filter((n) => n.type === "symbol" && n.title.includes("src/")).length,
      ).toBe(2);
    } finally {
      cleanup(root);
    }
  });
  it("applies include and exclude globs", async () => {
    const root = fixture(files);
    try {
      const only = await extract(root, [], {
        include: ["src/**"],
        exclude: ["**/*.luau", "bad.ts"],
      });
      expect(Object.keys(fileNodes(only.nodes)).sort()).toEqual(["src/ok.ts"]);
      expect(only.summary.skipped["excluded-glob"]).toBeGreaterThan(5);
    } finally {
      cleanup(root);
    }
  });
  it("reads the .cboard.json code block", () => {
    const root = fixture({
      ".cboard.json": JSON.stringify({ code: { exclude: ["*.md"], maxFileBytes: 10, bad: 1 } }),
    });
    try {
      expect(codeConfig(root)).toEqual({ exclude: ["*.md"], maxFileBytes: 10 });
      expect(codeConfig(join(root, "nowhere"))).toEqual({});
    } finally {
      cleanup(root);
    }
  });
  it("syncs HEAD of a dirty tree and flags it instead of throwing", async () => {
    const root = fixture(files);
    try {
      writeFileSync(join(root, "src/ok.ts"), "export function changed() {}\n");
      writeFileSync(join(root, "untracked.ts"), "export const x = 1;\n");
      const result = await extract(root);
      expect(result.summary.dirty).toBe(true);
      expect(result.nodes.some((n) => n.title.includes("src/ok.ts#good"))).toBe(true);
      expect(result.nodes.some((n) => n.title.includes("untracked.ts"))).toBe(false);
    } finally {
      cleanup(root);
    }
  });
});
