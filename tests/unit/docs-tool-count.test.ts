import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const read = (path: string): string =>
  readFileSync(new URL(`../../${path}`, import.meta.url), "utf8");

describe("published MCP tool count", () => {
  const tools = JSON.parse(read("crates/cboard-server/src/mcp/tools.json")) as unknown[];

  it.each(["README.md", "web-downloader/index.html"])("%s matches tools.json", (path) => {
    const counts = [...read(path).matchAll(/(\d+) tools\b/g)].map((m) => Number(m[1]));
    expect(counts.length).toBeGreaterThan(0);
    expect(new Set(counts)).toEqual(new Set([tools.length]));
  });
});
