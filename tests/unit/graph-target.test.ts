// Agents use the server in .cboard.json (hosted by default) unless CBOARD_GRAPH_URL points at a
// local graph.
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, describe, expect, it } from "vitest";
import { HOSTED_GRAPH, graphTarget } from "../../scripts/graph-target.js";

const HOSTED_EXAMPLE = "https://cboard.example.com";
const root = mkdtempSync(join(tmpdir(), "cboard-target-"));
afterAll(() => {
  rmSync(root, { recursive: true, force: true });
});
writeFileSync(
  join(root, ".cboard.json"),
  JSON.stringify({ server: HOSTED_EXAMPLE, projectId: "p", tokenFile: ".local/cboard-hosted.pat" }),
);

describe("graph target", () => {
  it("defaults to the configured hosted graph and its own PAT file", () => {
    expect(graphTarget({ CBOARD_TRUSTED_SERVERS: HOSTED_EXAMPLE }, root)).toEqual({
      hosted: true,
      api: HOSTED_EXAMPLE,
      patFile: join(root, ".local", "cboard-hosted.pat"),
    });
  });

  it("uses the local default and .local/cboard.pat without a .cboard.json", () => {
    const empty = join(root, "no-config");
    expect(graphTarget({}, empty)).toEqual({
      hosted: false,
      api: HOSTED_GRAPH,
      patFile: join(empty, ".local", "cboard.pat"),
    });
  });

  it("uses the local graph and dev PAT for a 127.0.0.1 or localhost URL", () => {
    for (const url of ["http://127.0.0.1:5394", "http://localhost:5394/"])
      expect(graphTarget({ CBOARD_GRAPH_URL: url, CBOARD_API_PORT: "6000" }, root)).toEqual({
        hosted: false,
        api: "http://127.0.0.1:6000",
        patFile: join(root, ".local", "cboard.pat"),
      });
  });

  it("accepts another https graph and refuses plain http", () => {
    expect(graphTarget({ CBOARD_GRAPH_URL: "https://cboard.example.org/" }, root).api).toBe(
      "https://cboard.example.org",
    );
    expect(() => graphTarget({ CBOARD_GRAPH_URL: "http://cboard.example.org" }, root)).toThrow(
      "https",
    );
  });
});
