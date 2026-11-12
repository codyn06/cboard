import { execFileSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { connect } from "../../scripts/cboard-connect.js";

const PROJECT = "11111111-2222-7333-8444-555555555555";
const dirs: string[] = [];
afterEach(() => {
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});
function repo() {
  const dir = mkdtempSync(join(tmpdir(), "cboard-connect-repoid-"));
  dirs.push(dir);
  execFileSync("git", ["init", "-q", dir], { stdio: "ignore" });
  return dir;
}
const config = (dir: string) =>
  JSON.parse(readFileSync(join(dir, ".cboard.json"), "utf8")) as Record<string, unknown>;
const run = (dir: string) => connect({ repo: dir, project: PROJECT, env: {} });

describe("cboard-connect repoId", () => {
  it("stores the root commit as repoId and keeps it on rerun", () => {
    const dir = repo();
    const g = (args: string[]) =>
      execFileSync("git", ["-c", "user.name=F", "-c", "user.email=f@example.invalid", ...args], {
        cwd: dir,
        encoding: "utf8",
      }).trim();
    g(["commit", "-q", "--allow-empty", "-m", "root"]);
    const root = g(["rev-list", "--max-parents=0", "HEAD"]);
    run(dir);
    expect(config(dir).repoId).toBe(root);
    g(["commit", "-q", "--allow-empty", "-m", "two"]);
    expect(run(dir).changed).not.toContain(".cboard.json");
    expect(config(dir).repoId).toBe(root);
  });

  it("omits repoId when there are no commits", () => {
    const dir = repo();
    run(dir);
    expect(config(dir)).not.toHaveProperty("repoId");
  });
});
