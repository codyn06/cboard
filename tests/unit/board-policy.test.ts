import { expect, it } from "vitest";
import { evaluateGraphPolicy } from "../../packages/access/src/policy.js";

it("requires explicit board scopes and forbids agent writes to human surfaces", () => {
  const caller = {
    kind: "agent",
    public: false,
    member: true,
    writer: true,
    scopes: ["board:read", "board:write"],
  };
  expect(evaluateGraphPolicy({ ...caller, action: "board.read" })).toBe(true);
  expect(evaluateGraphPolicy({ ...caller, action: "board.write", surface: "ai" })).toBe(true);
  expect(evaluateGraphPolicy({ ...caller, action: "board.write", surface: "human" })).toBe(false);
  expect(
    evaluateGraphPolicy({
      ...caller,
      action: "board.write",
      surface: "ai",
      scopes: ["graph:contribute"],
    }),
  ).toBe(false);
  expect(
    evaluateGraphPolicy({ ...caller, action: "board.write", surface: "ai", writer: false }),
  ).toBe(false);
});

it.each([
  ["anonymous", true, false, false, [], "board.read", "human", true],
  ["anonymous", false, false, false, [], "board.read", "ai", false],
  ["human", false, true, true, [], "board.read", "human", true],
  ["human", false, true, true, ["board:write"], "board.write", "ai", false],
  // A public project's boards read like an anonymous reader's, scope or not (#193).
  ["agent", true, true, true, [], "board.read", "ai", true],
  ["agent", false, true, true, [], "board.read", "ai", false],
  ["agent", false, true, true, ["board:write"], "board.read", "ai", false],
  ["agent", false, true, true, ["board:read"], "board.write", "ai", false],
  ["agent", false, false, true, ["board:write"], "board.write", "ai", false],
  ["agent", false, true, true, ["board:write"], "board.write", "", false],
] as const)(
  "enforces board policy matrix row %s %s %s %s %s %s %s",
  (kind, publicProject, member, writer, scopes, action, surface, allowed) => {
    expect(
      evaluateGraphPolicy({
        kind,
        public: publicProject,
        member,
        writer,
        scopes: [...scopes],
        action,
        surface,
      }),
    ).toBe(allowed);
  },
);
