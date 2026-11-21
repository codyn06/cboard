import { execFile, execFileSync, execSync } from "node:child_process";
import { randomBytes } from "node:crypto";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { afterAll, beforeAll, expect, it } from "vitest";
import { newId } from "@cboard/contracts";
import { issueAccessToken } from "@cboard/access";
import { ContextApi } from "@codyn06/cboard";
import { createGraphHandler } from "@cboard/mcp";
import { createServer } from "../../apps/server/dist/index.js";
import { World } from "./harness.js";

// #119: pack @codyn06/cboard, install the tarball into a directory that has no cboard checkout, then
// run `cboard connect`, `cboard check` and `cboard sync` from it against a real server.
const packageDir = resolve(import.meta.dirname, "../../packages/code-context");
let w: World;
beforeAll(async () => {
  w = await World.create();
});
afterAll(async () => {
  await w.close();
});

const run = (command: string, cwd: string, env?: NodeJS.ProcessEnv) =>
  execSync(command, { cwd, env: env ?? process.env, encoding: "utf8", stdio: "pipe" });

it("packs, installs outside the checkout, then connects, checks and syncs a repository", async () => {
  const scratch = mkdtempSync(join(tmpdir(), "cboard-pack-"));
  // #160: the CLI keeps its sync head cache under the user cache dir; point it into scratch instead.
  const cacheHome = join(scratch, "cache");
  const project = newId(),
    user = newId(),
    agent = newId(),
    grant = newId();
  await w.owner.query("INSERT INTO projects VALUES($1,'Package integration','private',$2)", [
    project,
    user,
  ]);
  await w.owner.query("INSERT INTO project_members VALUES($1,$2,'editor',NULL)", [project, user]);
  await w.owner.query("INSERT INTO agent_clients VALUES($1,$2,'extractor')", [agent, user]);
  await w.owner.query(
    "INSERT INTO agent_grants VALUES($1,$2,$3,$4,ARRAY['graph:read','graph:context'],NULL)",
    [grant, agent, project, user],
  );
  const pat = await issueAccessToken(w.owner, grant, new Date(Date.now() + 3600000));
  const secret = randomBytes(48);
  const server = createServer({
    db: w.db,
    sessionSecret: secret,
    handler: createGraphHandler({ pool: w.runtimePool, sessionSecret: secret }),
  });
  await new Promise<void>((resolveListen) => server.listen(0, "127.0.0.1", resolveListen));
  const url = `http://127.0.0.1:${String((server.address() as AddressInfo).port)}`;
  try {
    // Pack (prepack builds dist/ and the kit), then install the tarball into a bare project.
    // The prepack script prints before the JSON report, so parse from the report's opening bracket.
    const output = run(`npm pack --json --pack-destination "${scratch}"`, packageDir);
    const packed = JSON.parse(output.slice(output.indexOf("[\n"))) as {
      filename: string;
      files: { path: string }[];
    }[];
    const tarball = join(scratch, packed[0]?.filename ?? "missing.tgz");
    const paths = (packed[0]?.files ?? []).map((f) => f.path);
    expect(paths).toEqual(
      expect.arrayContaining([
        "bin/cboard.js",
        "dist/cboard.js",
        "kit/cboard-connect.js",
        "kit/cboard-kit/config.js",
        "kit/cboard-kit/skill/SKILL.md",
        "LICENSE",
        "THIRD_PARTY_NOTICES",
      ]),
    );
    // Runtime data folders (query files, vendored grammars) must ship whenever they exist.
    for (const folder of ["queries", "grammars"])
      if (existsSync(join(packageDir, folder)))
        expect(
          paths.some((p) => p.startsWith(`${folder}/`)),
          folder,
        ).toBe(true);
    expect(paths.filter((p) => /^(src|tests?)\/|\.map$|tsbuildinfo$/.test(p))).toEqual([]);

    const consumer = join(scratch, "consumer");
    mkdirSync(consumer);
    writeFileSync(join(consumer, "package.json"), '{"name":"consumer","private":true}\n');
    run(`npm install --no-audit --no-fund "${tarball}"`, consumer);
    const installed = join(consumer, "node_modules", "@codyn06", "cboard");
    // Async on purpose: the server under test runs in this process and must keep answering.
    const runNode = (args: string[], cwd: string) =>
      new Promise<{ status: number; stdout: string; stderr: string }>((done) => {
        execFile(
          process.execPath,
          args,
          {
            cwd,
            encoding: "utf8",
            env: {
              ...process.env,
              CBOARD_PAT: pat.token,
              CBOARD_API_PORT: new URL(url).port,
              XDG_CACHE_HOME: cacheHome,
              LOCALAPPDATA: cacheHome,
            },
          },
          (error, stdout, stderr) => {
            const code = (error as { code?: unknown } | null)?.code;
            done({ status: error ? (typeof code === "number" ? code : 1) : 0, stdout, stderr });
          },
        );
      });
    const cboard = (args: string[], cwd: string) =>
      runNode([join(installed, "bin", "cboard.js"), ...args], cwd);
    const version = (
      JSON.parse(readFileSync(join(installed, "package.json"), "utf8")) as { version: string }
    ).version;

    const help = await cboard(["--help"], consumer);
    expect(help.status).toBe(0);
    for (const command of ["connect", "sync", "check"]) expect(help.stdout).toContain(command);
    expect((await cboard(["--version"], consumer)).stdout.trim()).toBe(version);
    expect((await cboard(["bogus"], consumer)).status).toBe(2);

    // A repository with one committed file.
    const repo = join(scratch, "repo");
    mkdirSync(join(repo, "src"), { recursive: true });
    const git = (...args: string[]) =>
      execFileSync("git", ["-C", repo, ...args], { stdio: "pipe", encoding: "utf8" });
    git("init", "-q");
    git("config", "user.email", "test@example.com");
    git("config", "user.name", "Test");
    git("config", "commit.gpgsign", "false");
    writeFileSync(join(repo, "src", "hello.ts"), "export function hello() { return 1; }\n");
    git("add", "-A");
    git("commit", "-q", "-m", "init");

    const connected = await cboard(["connect", "--project", project, "--server", url], repo);
    expect(connected.status, connected.stderr).toBe(0);
    for (const file of [
      "config.js",
      "mcp.js",
      "headers.js",
      "connect-check.js",
      "brief.js",
      "package.json",
    ])
      expect(existsSync(join(repo, ".cboard", file)), file).toBe(true);
    expect(JSON.parse(readFileSync(join(repo, ".cboard", "package.json"), "utf8"))).toEqual({
      type: "module",
      version,
    });
    expect(existsSync(join(repo, ".claude", "skills", "cboard-graph", "SKILL.md"))).toBe(true);
    expect(JSON.parse(readFileSync(join(repo, ".cboard.json"), "utf8"))).toMatchObject({
      projectId: project,
    });

    const hook = await runNode([".cboard/connect-check.js"], repo);
    expect(hook.status, hook.stderr).toBe(0);
    expect(hook.stderr).toContain("CONNECTED");

    const checked = await cboard(["check"], repo);
    expect(checked.stderr).toContain("CONNECTED");
    expect(checked.status).toBe(0);

    // Commit the generated files too, as a user would, so the sync reads a clean HEAD.
    git("add", "-A");
    git("commit", "-q", "-m", "connect");
    const synced = await cboard(["sync"], repo);
    expect(synced.status, synced.stderr).toBe(0);
    // The head cache landed in the temp dir, proving the override is honored.
    expect(existsSync(join(cacheHome, "cboard", "sync"))).toBe(true);
    const api = new ContextApi(url, project, pat.token);
    const nodes = (await api.all({})).nodes;
    expect(nodes.some((n) => n.type === "file" && n.title.includes("hello.ts"))).toBe(true);
  } finally {
    await new Promise<void>((done) => {
      server.close(() => {
        done();
      });
    });
    rmSync(scratch, { recursive: true, force: true });
  }
}, 300_000);
