import { readFileSync } from "node:fs";
import { afterEach, describe, expect, it, vi } from "vitest";
import { main } from "../../packages/code-context/src/cboard.js";
import { kitVersion } from "../../scripts/cboard-connect.js";

const packageVersion = (
  JSON.parse(readFileSync("packages/code-context/package.json", "utf8")) as { version: string }
).version;

afterEach(() => {
  vi.restoreAllMocks();
});

describe("cboard command dispatcher", () => {
  it("lists connect, sync and check in --help", async () => {
    const log = vi.spyOn(console, "log").mockImplementation(() => undefined);
    expect(await main(["--help"])).toBe(0);
    const text = String(log.mock.calls[0]?.[0]);
    for (const command of ["connect", "sync", "check"]) expect(text).toContain(command);
  });

  it("prints the package version", async () => {
    const log = vi.spyOn(console, "log").mockImplementation(() => undefined);
    expect(await main(["--version"])).toBe(0);
    expect(log).toHaveBeenCalledWith(packageVersion);
  });

  it("shows per-command help without running the command", async () => {
    const log = vi.spyOn(console, "log").mockImplementation(() => undefined);
    for (const command of ["connect", "sync", "check"]) {
      expect(await main([command, "--help"])).toBe(0);
    }
    expect(log).toHaveBeenCalledTimes(3);
  });

  it("prints the help and exits 2 for an unknown or missing command", async () => {
    const error = vi.spyOn(console, "error").mockImplementation(() => undefined);
    expect(await main(["bogus"])).toBe(2);
    expect(await main([])).toBe(2);
    expect(String(error.mock.calls.at(-1)?.[0])).toContain("Usage: cboard");
  });
});

describe("kit version", () => {
  it("is the version of the package that owns the kit", () => {
    expect(kitVersion()).toBe(packageVersion);
  });
});
