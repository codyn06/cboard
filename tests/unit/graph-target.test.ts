// #33 cutover: agents use the hosted graph unless CBOARD_GRAPH_URL points at a local one.
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { HOSTED_GRAPH, graphTarget } from "../../scripts/graph-target.js";

const root = join("repo");

describe("graph target", () => {
  it("defaults to the hosted graph and its own PAT file", () => {
    expect(graphTarget({}, root)).toEqual({
      hosted: true,
      api: HOSTED_GRAPH,
      patFile: join(root, ".local", "cboard-hosted.pat"),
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
