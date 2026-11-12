import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it, vi } from "vitest";
import { repository } from "../../packages/code-context/src/extract.js";

const gitIn = (cwd: string, args: string[]) =>
  execFileSync("git", ["-c", "user.name=F", "-c", "user.email=f@example.invalid", ...args], {
    cwd,
    encoding: "utf8",
    stdio: ["ignore", "pipe", "ignore"],
  }).trim();

function fixture(config?: object) {
  const base = mkdtempSync(join(tmpdir(), "cboard-repoid-"));
  const a = join(base, "a");
  mkdirSync(a);
  gitIn(a, ["init", "-q"]);
  writeFileSync(join(a, "x.ts"), "export const x = 1;");
  if (config) writeFileSync(join(a, ".cboard.json"), JSON.stringify(config));
  gitIn(a, ["add", "."]);
  gitIn(a, ["commit", "-q", "-m", "init"]);
  return { base, a };
}
function clone(base: string, a: string, name: string) {
  const dest = join(base, name);
  gitIn(base, ["clone", "-q", a, dest]);
  gitIn(dest, ["remote", "remove", "origin"]);
  return dest;
}

describe("repository identity without an origin remote", () => {
  it("two origin-less clones with a repoId share a namespace", () => {
    const { base, a } = fixture({ repoId: "abc123" });
    try {
      const b = clone(base, a, "b");
      const c = clone(base, a, "c");
      expect(repository(b).namespace).toBe(repository(c).namespace);
      expect(repository(b).repo).toBe("local:abc123");
    } finally {
      rmSync(base, { recursive: true, force: true });
    }
  });

  it("origin wins over repoId", () => {
    const { base, a } = fixture({ repoId: "abc123" });
    try {
      gitIn(a, ["remote", "add", "origin", "https://example.invalid/o/r.git"]);
      expect(repository(a).repo).toBe("https://example.invalid/o/r.git");
    } finally {
      rmSync(base, { recursive: true, force: true });
    }
  });

  it("warns once when falling back to the machine-local git dir", () => {
    const { base, a } = fixture();
    const warn = vi.spyOn(console, "error").mockImplementation(() => undefined);
    try {
      repository(a);
      repository(a);
      expect(warn).toHaveBeenCalledTimes(1);
    } finally {
      warn.mockRestore();
      rmSync(base, { recursive: true, force: true });
    }
  });
});
