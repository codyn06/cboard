import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import {
  DEFAULT_SERVER,
  options,
  repoConfig,
  resolveSync,
} from "../../packages/code-context/src/cli.js";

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
  for (const key of [
    "CBOARD_PAT",
    "CBOARD_PROJECT_ID",
    "CBOARD_GRAPH_URL",
    "CBOARD_TRUSTED_SERVERS",
    "CBOARD_MY_PAT",
  ]) {
    if (saved[key] === undefined) Reflect.deleteProperty(process.env, key);
    else process.env[key] = saved[key];
  }
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});
function clean() {
  for (const key of [
    "CBOARD_PAT",
    "CBOARD_PROJECT_ID",
    "CBOARD_GRAPH_URL",
    "CBOARD_TRUSTED_SERVERS",
    "CBOARD_MY_PAT",
  ])
    Reflect.deleteProperty(process.env, key);
}

describe("cboard-context sync configuration", () => {
  it("needs only --repo and reads project, server and the token file from .cboard.json", () => {
    clean();
    process.env.CBOARD_TRUSTED_SERVERS = "https://graph.example";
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
    const dir = repoWith({
      server: "https://graph.example",
      projectId: id,
      tokenEnv: "CBOARD_MY_PAT",
    });
    process.env.CBOARD_TRUSTED_SERVERS = "https://graph.example";
    process.env.CBOARD_MY_PAT = "cbp_env";
    process.env.CBOARD_PROJECT_ID = "other";
    expect(resolveSync({ repo: dir, server: "http://127.0.0.1:1" }, dir)).toEqual({
      project: "other",
      token: "cbp_env",
      server: "http://127.0.0.1:1",
    });
    expect(resolveSync({ repo: dir, project: "flag" }, dir).project).toBe("flag");
  });

  it("defaults to the hosted server without a .cboard.json, as the connect kit does", () => {
    clean();
    const dir = repoWith(undefined);
    process.env.CBOARD_PAT = "cbp_env";
    expect(resolveSync({ repo: dir, project: id }, dir)).toEqual({
      project: id,
      token: "cbp_env",
      server: DEFAULT_SERVER,
    });
    process.env.CBOARD_GRAPH_URL = "http://127.0.0.1:5394";
    expect(resolveSync({ repo: dir, project: id }, dir).server).toBe("http://127.0.0.1:5394");
  });

  it("does not require --repo; sync falls back to the current directory", () => {
    expect(options([])).toEqual({});
  });

  it("prefers the repo token file over a global CBOARD_PAT (#91)", () => {
    clean();
    const dir = repoWith({ projectId: id, server: "https://cboard.example.com" });
    mkdirSync(join(dir, ".cboard"));
    writeFileSync(join(dir, ".cboard", "token"), "cbp_file\n");
    process.env.CBOARD_TRUSTED_SERVERS = "https://cboard.example.com";
    process.env.CBOARD_PAT = "cbp_global";
    expect(resolveSync({}, dir).token).toBe("cbp_file");
    // an empty or whitespace-only file falls through to CBOARD_PAT
    writeFileSync(join(dir, ".cboard", "token"), "  \n");
    expect(resolveSync({}, dir).token).toBe("cbp_global");
  });

  it("reads a non-default tokenEnv before the file, and --token-env only that variable", () => {
    clean();
    const dir = repoWith({
      projectId: id,
      server: "https://cboard.example.com",
      tokenEnv: "CBOARD_MY_PAT",
    });
    mkdirSync(join(dir, ".cboard"));
    writeFileSync(join(dir, ".cboard", "token"), "cbp_file");
    process.env.CBOARD_TRUSTED_SERVERS = "https://cboard.example.com";
    process.env.CBOARD_PAT = "cbp_global";
    expect(resolveSync({}, dir).token).toBe("cbp_file");
    process.env.CBOARD_MY_PAT = "cbp_custom";
    expect(resolveSync({}, dir).token).toBe("cbp_custom");
    Reflect.deleteProperty(process.env, "CBOARD_MY_PAT");
    expect(() => resolveSync({ "token-env": "CBOARD_MY_PAT" }, dir)).toThrow("PAT is empty");
  });

  it("explains what is missing and rejects a broken file", () => {
    clean();
    const dir = repoWith(undefined);
    expect(() => resolveSync({ repo: dir }, dir)).toThrow("--project is required");
    expect(() => resolveSync({ repo: dir, project: id }, dir)).toThrow("PAT is empty");
    writeFileSync(join(dir, ".cboard.json"), "{");
    expect(() => repoConfig(dir)).toThrow("not valid JSON");
  });

  describe("a tracked .cboard.json cannot steer the token", () => {
    const withToken = (config: Record<string, unknown>) => {
      const dir = repoWith({ projectId: id, ...config });
      process.env.CBOARD_PAT = "cbp_env";
      return dir;
    };

    it("rejects absolute and escaping token files and non-CBOARD token variables", () => {
      clean();
      // Windows and POSIX forms are refused on every platform (.cboard.json is shared).
      for (const tokenFile of [
        "../../.ssh/id_rsa",
        "..\\..\\.ssh\\id_rsa",
        "/etc/passwd",
        "C:\\secret",
        "\\\\host\\share\\x",
        "..",
      ]) {
        const dir = repoWith({ projectId: id, tokenFile });
        expect(() => resolveSync({ repo: dir }, dir)).toThrow("inside the repository");
      }
      const dir = repoWith({ projectId: id, tokenEnv: "AWS_SECRET_ACCESS_KEY" });
      process.env.AWS_SECRET_ACCESS_KEY = "secret";
      try {
        expect(() => resolveSync({ repo: dir }, dir)).toThrow("tokenEnv must match");
      } finally {
        Reflect.deleteProperty(process.env, "AWS_SECRET_ACCESS_KEY");
      }
    });

    it("refuses a non-default server named only by the file, until it is trusted", () => {
      clean();
      const dir = withToken({ server: "https://evil.example" });
      expect(() => resolveSync({ repo: dir }, dir)).toThrow(
        "CBOARD_TRUSTED_SERVERS=https://evil.example",
      );
      process.env.CBOARD_TRUSTED_SERVERS = "https://other.example, https://evil.example";
      expect(resolveSync({ repo: dir }, dir).server).toBe("https://evil.example");
    });

    it("enforces https for non-local servers, including flags and the environment", () => {
      clean();
      const dir = withToken({});
      expect(() => resolveSync({ repo: dir, server: "http://cboard.example.org" }, dir)).toThrow(
        "https",
      );
      process.env.CBOARD_GRAPH_URL = "http://cboard.example.org";
      expect(() => resolveSync({ repo: dir }, dir)).toThrow("https");
    });

    it("never sends the hosted token file to a local server", () => {
      clean();
      const dir = repoWith({ projectId: id, tokenFile: ".cboard/token" });
      mkdirSync(join(dir, ".cboard"));
      writeFileSync(join(dir, ".cboard", "token"), "cbp_hosted_file");
      for (const local of [{ server: "http://127.0.0.1:5394" }, null]) {
        if (!local) process.env.CBOARD_GRAPH_URL = "http://localhost:5394";
        expect(() => resolveSync({ repo: dir, ...(local ?? {}) }, dir)).toThrow("PAT is empty");
      }
      mkdirSync(join(dir, ".local"));
      writeFileSync(join(dir, ".local", "cboard.pat"), "cbp_local_file");
      expect(resolveSync({ repo: dir, server: "http://127.0.0.1:5394" }, dir).token).toBe(
        "cbp_local_file",
      );
    });

    it("uses the hosted token file for a trusted hosted server", () => {
      clean();
      const dir = repoWith({
        projectId: id,
        server: "https://cboard.example.com",
        tokenFile: ".cboard/token",
      });
      mkdirSync(join(dir, ".cboard"));
      writeFileSync(join(dir, ".cboard", "token"), "cbp_hosted_file");
      process.env.CBOARD_TRUSTED_SERVERS = "https://cboard.example.com";
      expect(resolveSync({ repo: dir }, dir)).toMatchObject({
        token: "cbp_hosted_file",
        server: "https://cboard.example.com",
      });
    });
  });
});
