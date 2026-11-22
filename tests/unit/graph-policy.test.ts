import { describe, expect, it } from "vitest";
import { evaluateGraphPolicy, GRAPH_POLICIES } from "../../packages/access/dist/index.js";
const base = {
  kind: "anonymous",
  action: "graph.read",
  public: false,
  member: false,
  writer: false,
  scopes: [] as string[],
};
describe("graph Cedar policy", () => {
  it.each([
    [{}, false],
    [{ public: true }, true],
    [{ kind: "human", member: true }, true],
    [{ kind: "human", member: true, writer: true, action: "graph.contribute" }, false],
    [{ kind: "agent", member: true, scopes: ["graph:read"] }, true],
    [{ kind: "agent", public: true, scopes: ["graph:read"] }, true],
    [{ kind: "agent", public: true }, true],
    [{ kind: "agent", public: true, action: "board.read" }, true],
    [{ kind: "agent", action: "graph.read" }, false],
    [
      { kind: "agent", public: true, action: "graph.contribute", scopes: ["graph:contribute"] },
      false,
    ],
    [{ kind: "agent", public: true, action: "board.write", scopes: ["board:write"] }, false],
    [
      {
        kind: "agent",
        member: true,
        writer: true,
        action: "graph.contribute",
        scopes: ["graph:contribute"],
      },
      true,
    ],
    [
      {
        kind: "agent",
        member: true,
        writer: true,
        action: "graph.contribute",
        scopes: ["graph:context"],
      },
      true,
    ],
    [
      {
        kind: "agent",
        member: true,
        writer: false,
        action: "graph.contribute",
        scopes: ["graph:contribute"],
      },
      false,
    ],
    [{ kind: "agent", member: true, scopes: ["graph:context"] }, false],
    [{ kind: "reviewer", member: true, writer: true, action: "graph.contribute" }, false],
    [{ action: "other", public: true }, false],
  ] as const)("matrix %j", (change, allowed) => {
    expect(
      evaluateGraphPolicy({
        ...base,
        ...change,
        scopes: [...("scopes" in change ? change.scopes : [])],
      }),
    ).toBe(allowed);
  });
  it("denies parse failures and allow plus evaluation errors", () => {
    expect(evaluateGraphPolicy({ ...base, public: true }, "invalid policy")).toBe(false);
    expect(
      evaluateGraphPolicy(
        { ...base, public: true },
        GRAPH_POLICIES + "permit(principal,action,resource) when { context.missing };",
      ),
    ).toBe(false);
  });
});
