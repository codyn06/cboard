/* Regression: TS/JS extraction output must not change when the language adapters are refactored. */
import { describe, it, expect } from "vitest";
import { mkdtempSync, mkdirSync, writeFileSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { execFileSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import { extract } from "../../packages/code-context/src/extract.js";

const snapshotPath = join(
  dirname(fileURLToPath(import.meta.url)),
  "..",
  "fixtures",
  "code-context-adapters.snapshot.json",
);

const bigBody = (name: string) =>
  `export function ${name}() {\n  const parts = [];\n` +
  Array.from(
    { length: 260 },
    (_, i) => `  parts.push("line number ${String(i)} of a long body ......");\n`,
  ).join("") +
  "  return parts;\n}\n";
const bigOverloads =
  "export function big2(a: number): number;\nexport function big2(a: string): string;\nexport function big2(a: any) {\n" +
  `  // ${"x".repeat(100)}\n`.repeat(90) +
  "  return a;\n}\n";

const files: Record<string, string> = {
  "src/lib/shapes.ts": `export interface Shape {
  area(): number;
  name: string;
}
export type Id = string | number;
export enum Color {
  Red,
  Green,
}
export abstract class Base implements Shape {
  name = "base";
  abstract area(): number;
  describe(): string {
    return helper(this.name);
  }
}
export class Circle extends Base implements Shape {
  constructor(private r: number) {
    super();
  }
  area(): number {
    return Math.PI * this.r * this.r;
  }
  scale(f: number): Circle {
    return new Circle(this.r * f);
  }
}
function helper(text: string): string {
  return text.toUpperCase();
}
export function pick(value: string): string;
export function pick(value: number): number;
export function pick(value: Id): Id {
  return helper(String(value));
}
export const double = (n: number): number => n * 2;
const hidden = function (n: number) {
  return double(n);
};
export const answer = 42;
export default function () {
  return hidden(1);
}
`,
  "src/lib/index.ts": `export * from "./shapes.js";
export { double } from "./shapes";
import type { Shape } from "./shapes";
export type { Shape };
`,
  "src/util/format.tsx": `import { Circle } from "../lib";
import { pick } from "../lib/shapes.js";
import React from "react";
import data from "./missing";
export function Label(props: { c: Circle }) {
  const v = pick("x");
  return <span>{v}</span>;
}
export default class Panel {
  render() {
    return Label({ c: new Circle(1) });
  }
}
`,
  "src/util/legacy.js": `import { helper } from "./legacy2.js";
function outer() {
  function inner() {
    return helper();
  }
  return inner();
}
class Thing {
  go() {
    return outer();
  }
}
module.exports = { Thing };
export { outer };
`,
  "src/util/legacy2.js": `export function helper() {
  return 1;
}
`,
  "src/util/view.jsx": `import { helper } from "./legacy2";
export const View = () => <div>{helper()}</div>;
export function make() {
  return View();
}
`,
  "src/util/mod.mts": `import { helper } from "./legacy2.js";
export function run(): number {
  return helper();
}
`,
  "src/util/cjs.cjs": `function main() {
  return 1;
}
module.exports = { main };
`,
  "src/util/broken.ts": "export function broken( {\n",
  "web/entry.mjs": `import { make } from "../src/util/view.jsx";
export function start() {
  return make();
}
`,
  "src/util/big.ts": bigBody("big") + bigOverloads,
};

const fixtureRepo = () => {
  const root = mkdtempSync(join(tmpdir(), "cboard-adapters-fixture-"));
  const git = (...args: string[]) =>
    execFileSync("git", args, {
      cwd: root,
      stdio: "ignore",
      env: {
        ...process.env,
        GIT_AUTHOR_NAME: "Fixture",
        GIT_AUTHOR_EMAIL: "fixture@example.invalid",
        GIT_COMMITTER_NAME: "Fixture",
        GIT_COMMITTER_EMAIL: "fixture@example.invalid",
        GIT_AUTHOR_DATE: "2020-01-01T00:00:00Z",
        GIT_COMMITTER_DATE: "2020-01-01T00:00:00Z",
      },
    });
  git("init");
  // A fixed origin keeps the repository namespace (and so every key) stable across machines.
  git("remote", "add", "origin", "https://example.invalid/fixture.git");
  for (const [path, content] of Object.entries(files)) {
    mkdirSync(dirname(join(root, path)), { recursive: true });
    writeFileSync(join(root, path), content);
  }
  git("add", "-A");
  git("commit", "-m", "fixture");
  return root;
};

const sorted = (nodes: { clientKey: string }[], edges: object[]) => ({
  nodes: [...nodes].sort((a, b) => (a.clientKey < b.clientKey ? -1 : 1)),
  edges: [...edges].sort((a, b) => {
    const x = JSON.stringify(a),
      y = JSON.stringify(b);
    return x < y ? -1 : x > y ? 1 : 0;
  }),
});

describe("TS/JS extraction snapshot", () => {
  it("matches the recorded node and edge set", async () => {
    const root = fixtureRepo();
    try {
      const result = await extract(root);
      const text = JSON.stringify({
        ...sorted(result.nodes, result.edges),
        summary: { ...result.summary, dirty: undefined },
      }).replaceAll(result.commit, "<commit>");
      const actual: unknown = JSON.parse(text);
      if (process.env.UPDATE_SNAPSHOT) writeFileSync(snapshotPath, JSON.stringify(actual, null, 2));
      expect(actual).toEqual(JSON.parse(readFileSync(snapshotPath, "utf8")));
      // Sanity: the fixture exercises what the snapshot is meant to pin.
      expect(result.summary.parseErrors).toEqual(["src/util/broken.ts"]);
      expect(result.edges.some((e) => e.type === "imports")).toBe(true);
      expect(result.edges.some((e) => e.type === "implements")).toBe(true);
      expect(result.nodes.some((n) => n.properties.bodyTruncated === true)).toBe(true);
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });
});
