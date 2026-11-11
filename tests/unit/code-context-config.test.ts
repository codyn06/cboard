import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { options, repoConfig, resolveSync } from "../../packages/code-context/src/cli.js";

// cboard-context sync reads project, server and token from the repository's .cboard.json
// (written by cboard-connect) when the flags are omitted.
const id = "019a4000-0000-7000-8000-000000000011";
const dirs: string[] = [];
function repoWith(config: unknown) {
  const dir = mkdtempSync(join(tmpdir(), "cboard-cli-"));
  dirs.push(dir);
  if (config !== undefined) writeFileSync(join(dir, ".cboard.json"), JSON.stringify(config));
  return dir;
}
const saved = { ...process.env };
afterEach(() => {
  for (const key of ["CBOARD_PAT", "CBOARD_PROJECT_ID", "CBOARD_GRAPH_URL", "MY_PAT"]) {
    if (saved[key] === undefined) Reflect.deleteProperty(process.env, key);
    else process.env[key] = saved[key];
  }
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});
function clean() {
  for (const key of ["CBOARD_PAT", "CBOARD_PROJECT_ID", "CBOARD_GRAPH_URL", "MY_PAT"])
    Reflect.deleteProperty(process.env, key);
}

describe("cboard-context sync configuration", () => {
  it("needs only --repo and reads project, server and the token file from .cboard.json", () => {
    clean();
    const dir = repoWith({
      server: "https://graph.example",
      projectId: id,
      tokenFile: ".cboard/token",
      tokenEnv: "CBOARD_PAT",
    });
    mkdirSync(join(dir, ".cboard"));
    writeFileSync(join(dir, ".cboard", "token"), "cbp_from_file\n");
    expect(options(["--repo", dir])).toEqual({ repo: dir });
    expect(resolveSync(options(["--repo", dir]), dir)).toEqual({
      project: id,
      token: "cbp_from_file",
      server: "https://graph.example",
    });
  });

  it("lets the environment and explicit flags win over the file", () => {
    clean();
    const dir = repoWith({ server: "https://graph.example", projectId: id, tokenEnv: "MY_PAT" });
    process.env.MY_PAT = "cbp_env";
    process.env.CBOARD_PROJECT_ID = "other";
    expect(resolveSync({ repo: dir, server: "http://127.0.0.1:1" }, dir)).toEqual({
      project: "other",
      token: "cbp_env",
      server: "http://127.0.0.1:1",
    });
    expect(resolveSync({ repo: dir, project: "flag" }, dir).project).toBe("flag");
  });

  it("keeps the old explicit-flag behavior without a .cboard.json", () => {
    clean();
    const dir = repoWith(undefined);
    process.env.CBOARD_PAT = "cbp_env";
    expect(resolveSync({ repo: dir, project: id }, dir)).toEqual({
      project: id,
      token: "cbp_env",
      server: "http://127.0.0.1:5394",
    });
  });

  it("explains what is missing and rejects a broken file", () => {
    clean();
    const dir = repoWith(undefined);
    expect(() => resolveSync({ repo: dir }, dir)).toThrow("--project is required");
    expect(() => resolveSync({ repo: dir, project: id }, dir)).toThrow("PAT is empty");
    writeFileSync(join(dir, ".cboard.json"), "{");
    expect(() => repoConfig(dir)).toThrow("not valid JSON");
  });
});
