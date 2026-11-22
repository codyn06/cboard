import { describe, expect, it } from "vitest";
import { parsePreference, resolveTheme } from "../../apps/web/src/lib/theme.js";

describe("theme preference", () => {
  it("accepts light, dark and system; anything else is system", () => {
    expect(parsePreference("light")).toBe("light");
    expect(parsePreference("dark")).toBe("dark");
    expect(parsePreference("system")).toBe("system");
    for (const bad of [null, undefined, "", "Dark", "blue", "{}"])
      expect(parsePreference(bad)).toBe("system");
  });
  it("resolves system from the OS and keeps an explicit choice", () => {
    expect(resolveTheme("system", true)).toBe("dark");
    expect(resolveTheme("system", false)).toBe("light");
    expect(resolveTheme("light", true)).toBe("light");
    expect(resolveTheme("dark", false)).toBe("dark");
  });
});
