import { describe, expect, it } from "vitest";
import { landingProject, partition } from "../../apps/web/src/shell/lifecycle.js";

const p = (id: string, archived = false) => ({ id, archived });

describe("project lifecycle helpers", () => {
  it("splits active from archived projects", () => {
    const { active, archived } = partition([p("a"), p("b", true), p("c")]);
    expect(active.map((x) => x.id)).toEqual(["a", "c"]);
    expect(archived.map((x) => x.id)).toEqual(["b"]);
  });

  it("prefers the last-used active project", () => {
    expect(landingProject([p("a"), p("b")], "b")).toBe("b");
  });

  it("ignores a last-used project that is archived or gone", () => {
    expect(landingProject([p("a"), p("b", true)], "b")).toBe("a");
    expect(landingProject([p("a")], "deleted")).toBe("a");
    expect(landingProject([p("a")], null)).toBe("a");
  });

  it("is null when no project is active", () => {
    expect(landingProject([], "a")).toBeNull();
    expect(landingProject([p("a", true)], "a")).toBeNull();
  });
});
