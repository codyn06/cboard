/* eslint-disable @typescript-eslint/no-unsafe-member-access, @typescript-eslint/no-unsafe-assignment, @typescript-eslint/no-explicit-any -- request bodies are inspected by shape. */
import { execFileSync, spawn } from "node:child_process";
import {
  createCipheriv,
  createPublicKey,
  diffieHellman,
  generateKeyPairSync,
  hkdfSync,
  randomBytes,
} from "node:crypto";
import { existsSync, mkdtempSync, readFileSync, rmSync } from "node:fs";
import { createServer, type Server } from "node:http";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { CBOARD_ROOT, ConnectError, connectWithLogin } from "../../scripts/cboard-connect.js";
import { DeviceError } from "../../scripts/cboard-kit/device.js";

const PROJECT = "11111111-2222-7333-8444-55555555555a";
const TOKEN = "cbp_DEVICEFLOWSECRETDEVICEFLOWSECRETDEVICEFLOW1";
const cli = join(CBOARD_ROOT, "scripts", "cboard-connect.js");

type Step =
  | "pending"
  | "slow_down"
  | "denied"
  | "expired"
  | "ok"
  | "rate"
  | "rate-after"
  | "slow-after"
  | "pending-null";

/** The server half of cboard-device-v1, real encryption included. */
function encrypt(clientX: string, plain: string): string {
  const { publicKey, privateKey } = generateKeyPairSync("x25519");
  const client = createPublicKey({
    key: { kty: "OKP", crv: "X25519", x: clientX },
    format: "jwk",
  });
  const shared = diffieHellman({ privateKey, publicKey: client });
  const key = Buffer.from(hkdfSync("sha256", shared, Buffer.alloc(0), "cboard-device-v1", 32));
  const iv = randomBytes(12);
  const cipher = createCipheriv("aes-256-gcm", key, iv);
  cipher.setAAD(Buffer.from("cboard-device-v1"));
  const body = Buffer.concat([cipher.update(plain, "utf8"), cipher.final()]);
  const x = Buffer.from(String(publicKey.export({ format: "jwk" }).x), "base64url");
  return Buffer.concat([x, iv, body, cipher.getAuthTag()]).toString("base64url");
}

const servers: Server[] = [];
async function fakeServer(options: {
  steps?: Step[];
  codeStatus?: number;
  mcpStatus?: number;
  interval?: number;
  expiresIn?: number;
  /** Answers /mcp list_projects with these project ids (and whoami) instead of a 404. */
  mcpProjects?: string[];
}) {
  const steps = [...(options.steps ?? ["ok"])];
  const seen = { codeBodies: [] as any[], tokenCalls: 0, mcpTokens: [] as string[] };
  let clientKey = "";
  const server = createServer((req, res) => {
    let raw = "";
    req.on("data", (c: Buffer) => (raw += c.toString()));
    req.on("end", () => {
      const body = raw ? JSON.parse(raw) : {};
      const send = (
        status: number,
        payload: unknown,
        headers: Record<string, string> = {},
      ): true => {
        res.writeHead(status, { "content-type": "application/json", ...headers });
        res.end(JSON.stringify(payload));
        return true;
      };
      if (req.url === "/mcp" && options.mcpStatus) {
        return send(options.mcpStatus, { error: "unauthorized" });
      }
      if (req.url === "/mcp" && options.mcpProjects) {
        seen.mcpTokens.push(String(req.headers.authorization));
        const data =
          body.params?.name === "whoami"
            ? {
                scopes: ["graph:read"],
                readOnly: false,
                expiresAt: "2027-01-01T00:00:00Z",
                daysRemaining: 90,
              }
            : options.mcpProjects.map((id) => ({ id }));
        return send(200, {
          result: { content: [{ type: "text", text: JSON.stringify({ data }) }] },
        });
      }
      if (req.url === "/v1/device/code") {
        seen.codeBodies.push(body);
        if (options.codeStatus) return send(options.codeStatus, { error: { code: "X" } });
        clientKey = body.client_public_key;
        return send(200, {
          device_code: "dev-code",
          user_code: "ABCD-EFGH",
          verification_uri: "https://app.example/device",
          verification_uri_complete: "https://app.example/device?code=ABCD-EFGH",
          expires_in: options.expiresIn ?? 600,
          interval: options.interval ?? 5,
        });
      }
      if (req.url === "/v1/device/token") {
        seen.tokenCalls += 1;
        const step = (steps.length > 1 ? steps.shift() : steps[0]) ?? "ok";
        if (step === "rate-after")
          return send(429, { error: { code: "RATE_LIMITED" } }, { "retry-after": "12" });
        if (step === "slow-after")
          return send(400, { error: "slow_down", interval: 3 }, { "retry-after": "9" });
        if (step === "rate") return send(429, { error: { code: "RATE_LIMITED" } });
        if (step === "pending")
          return send(400, { error: "authorization_pending", interval: options.interval ?? 5 });
        if (step === "pending-null")
          return send(400, { error: "authorization_pending", interval: null });
        if (step === "slow_down") return send(400, { error: "slow_down", interval: 7 });
        if (step === "denied") return send(400, { error: "access_denied" });
        if (step === "expired") return send(400, { error: "expired_token" });
        return send(200, {
          encrypted_token: encrypt(clientKey, TOKEN),
          project_id: PROJECT,
          scopes: ["graph:read", "graph:contribute", "graph:context"],
          token_id: "tok",
          expires_at: "2027-01-01T00:00:00.000Z",
        });
      }
      return send(404, { error: "not found" });
    });
  });
  await new Promise<void>((r) => server.listen(0, "127.0.0.1", r));
  servers.push(server);
  return { url: `http://127.0.0.1:${String((server.address() as AddressInfo).port)}`, seen };
}

const dirs: string[] = [];
afterEach(async () => {
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
  await Promise.all(servers.splice(0).map((s) => new Promise((r) => s.close(r))));
});
function repo() {
  const dir = mkdtempSync(join(tmpdir(), "cboard-login-"));
  dirs.push(dir);
  execFileSync("git", ["init", "-q", dir], { stdio: "ignore" });
  return dir;
}

/** A clock that only advances when the code sleeps, and the sleeps it asked for. */
function clock() {
  let t = 1_000_000;
  const sleeps: number[] = [];
  return {
    sleeps,
    sleep: (ms: number) => {
      sleeps.push(ms);
      t += ms;
      return Promise.resolve();
    },
    now: () => t,
  };
}

function login(url: string, dir: string, extra: Record<string, unknown> = {}) {
  const c = clock();
  const printed: string[] = [];
  const done = connectWithLogin({
    repo: dir,
    server: url,
    env: {},
    login: { sleep: c.sleep, now: c.now, print: (l: string) => printed.push(l), open: null },
    ...extra,
  });
  return { done, printed, c };
}

describe("cboard connect browser login", () => {
  it("decrypts and saves the token, learns the project, keeps the token out of output and Git", async () => {
    const { url } = await fakeServer({});
    const dir = repo();
    const { done, printed } = login(url, dir);
    const result = await done;
    expect(result.code).toBe(0);
    expect(readFileSync(join(dir, ".local/cboard.pat"), "utf8").trim()).toBe(TOKEN);
    expect(JSON.parse(readFileSync(join(dir, ".cboard.json"), "utf8"))).toMatchObject({
      projectId: PROJECT,
      server: url,
    });
    expect(printed.join("\n")).toContain("ABCD-EFGH");
    expect(printed.join("\n")).toContain("https://app.example/device?code=ABCD-EFGH");
    const everything = [...printed, ...result.lines, ...result.warnings].join("\n");
    expect(everything).not.toContain(TOKEN);
    expect(result.lines.join("\n")).not.toContain("No token yet");
    // check-ignore exits 0 only for an ignored path.
    expect(() =>
      execFileSync("git", ["-C", dir, "check-ignore", "-q", "--", ".local/cboard.pat"]),
    ).not.toThrow();
    expect(readFileSync(join(dir, ".gitignore"), "utf8")).toContain(".local/cboard.pat");
  });

  it("sends only the client public key and a raw 32-byte X25519 value", async () => {
    const { url, seen } = await fakeServer({});
    await login(url, repo()).done;
    expect(Object.keys(seen.codeBodies[0] as object)).toEqual(["client_public_key"]);
    expect(Buffer.from(String(seen.codeBodies[0].client_public_key), "base64url")).toHaveLength(32);
  });

  it("waits through authorization_pending at the server interval, then succeeds", async () => {
    const { url, seen } = await fakeServer({ steps: ["pending", "pending", "ok"], interval: 5 });
    const { done, c } = login(url, repo());
    await done;
    expect(seen.tokenCalls).toBe(3);
    expect(c.sleeps).toEqual([5000, 5000, 5000]);
  });

  it("keeps the previous interval when authorization_pending sends a null interval", async () => {
    const { url } = await fakeServer({ steps: ["pending-null", "ok"], interval: 5 });
    const { done, c } = login(url, repo());
    await done;
    expect(c.sleeps).toEqual([5000, 5000]);
  });

  it("honours slow_down and its interval", async () => {
    const { url } = await fakeServer({ steps: ["slow_down", "ok"], interval: 5 });
    const { done, c } = login(url, repo());
    await done;
    expect(c.sleeps).toEqual([5000, 7000]);
  });

  it("stops with a clear message when the user denies", async () => {
    const { url } = await fakeServer({ steps: ["denied"] });
    const dir = repo();
    await expect(login(url, dir).done).rejects.toThrow(/denied/);
    expect(existsSync(join(dir, ".local/cboard.pat"))).toBe(false);
    expect(existsSync(join(dir, ".cboard.json"))).toBe(false);
  });

  it("stops when the server says the code expired", async () => {
    const { url } = await fakeServer({ steps: ["expired"] });
    await expect(login(url, repo()).done).rejects.toThrow(/expired/);
  });

  it("stops at expires_in when the browser never approves", async () => {
    const { url, seen } = await fakeServer({ steps: ["pending"], interval: 1, expiresIn: 3 });
    const { done } = login(url, repo());
    await expect(done).rejects.toThrow(/expired/);
    expect(seen.tokenCalls).toBeLessThanOrEqual(3);
  });

  it("explains an old server (404 on /v1/device/code)", async () => {
    const { url } = await fakeServer({ codeStatus: 404 });
    const { done } = login(url, repo());
    await expect(done).rejects.toThrow(DeviceError);
    await expect(login(url, repo()).done).rejects.toThrow(
      "this server does not support browser login; use --project <id> and a token (see docs/guides/using-cboard.md)",
    );
  });

  it("explains rate limiting (429 on /v1/device/code)", async () => {
    const { url } = await fakeServer({ codeStatus: 429 });
    await expect(login(url, repo()).done).rejects.toThrow(/rate limiting/);
  });

  it("backs off on a 429 while polling", async () => {
    const { url } = await fakeServer({ steps: ["rate", "ok"], interval: 5 });
    const { done, c } = login(url, repo());
    await done;
    expect(c.sleeps).toEqual([5000, 10_000]);
  });

  it("honours Retry-After on a 429 while polling (#157)", async () => {
    const { url } = await fakeServer({ steps: ["rate-after", "ok"], interval: 5 });
    const { done, c } = login(url, repo());
    await done;
    expect(c.sleeps).toEqual([5000, 12_000]);
  });

  it("honours Retry-After on slow_down when it exceeds the interval (#157)", async () => {
    const { url } = await fakeServer({ steps: ["slow-after", "ok"], interval: 5 });
    const { done, c } = login(url, repo());
    await done;
    expect(c.sleeps).toEqual([5000, 9000]);
  });

  it("raises a zero poll interval to the 1 second floor (#157)", async () => {
    const { url } = await fakeServer({ steps: ["pending", "ok"], interval: 0 });
    const { done, c } = login(url, repo());
    await done;
    expect(c.sleeps).toEqual([1000, 1000]);
  });

  it("rejects --project with a missing token without starting browser login", async () => {
    const { url, seen } = await fakeServer({});
    const opened: string[] = [];
    const c = clock();
    const done = connectWithLogin({
      repo: repo(),
      server: url,
      project: PROJECT,
      env: {},
      login: { sleep: c.sleep, now: c.now, print: () => undefined, open: (u) => opened.push(u) },
    });
    await expect(done).rejects.toThrow(ConnectError);
    await expect(done).rejects.toThrow(/missing.*\.local\/cboard\.pat.*\$CBOARD_PAT/);
    await expect(done).rejects.toThrow(/rerun without --project.*browser.*--no-login/);
    expect(seen.codeBodies).toHaveLength(0);
    expect(seen.tokenCalls).toBe(0);
    expect(opened).toEqual([]);
  });

  it.each([
    { project: PROJECT, visibleProject: PROJECT, allowed: true },
    { project: PROJECT.toUpperCase(), visibleProject: PROJECT, allowed: true },
    { project: PROJECT, visibleProject: "a-different-project", allowed: false },
  ])(
    "checks that an accepted token can access the explicit project ($allowed)",
    async ({ project, visibleProject, allowed }) => {
      const { url, seen } = await fakeServer({});
      const dir = repo();
      const fetchImpl = (() =>
        Promise.resolve(
          new Response(
            JSON.stringify({
              result: {
                content: [
                  { type: "text", text: JSON.stringify({ data: [{ id: visibleProject }] }) },
                ],
              },
            }),
            { status: 200 },
          ),
        )) as typeof fetch;
      const { writeFileSync, mkdirSync } = await import("node:fs");
      mkdirSync(join(dir, ".local"), { recursive: true });
      writeFileSync(join(dir, ".local/cboard.pat"), "cbp_existing\n");
      const result = connectWithLogin({
        repo: dir,
        project,
        server: url,
        env: {},
        login: { fetchImpl },
      });
      if (allowed) {
        await expect(result).resolves.toMatchObject({ code: 0 });
      } else {
        await expect(result).rejects.toThrow(/does not have access to project.*--no-login/);
        expect(existsSync(join(dir, ".cboard.json"))).toBe(false);
      }
      expect(seen.codeBodies).toHaveLength(0);
    },
  );

  it("rejects --project with a rejected token without starting browser login", async () => {
    const { url, seen } = await fakeServer({ mcpStatus: 401 });
    const dir = repo();
    const { writeFileSync, mkdirSync } = await import("node:fs");
    mkdirSync(join(dir, ".local"), { recursive: true });
    writeFileSync(join(dir, ".local/cboard.pat"), "cbp_revoked\n");
    const opened: string[] = [];
    const c = clock();
    const done = connectWithLogin({
      repo: dir,
      server: url,
      project: PROJECT,
      env: { CBOARD_API_PORT: new URL(url).port },
      login: {
        sleep: c.sleep,
        now: c.now,
        print: () => undefined,
        open: (u) => opened.push(u),
      },
    });
    await expect(done).rejects.toThrow(ConnectError);
    await expect(done).rejects.toThrow(
      /rejected by the server.*\.local\/cboard\.pat.*\$CBOARD_PAT/,
    );
    await expect(done).rejects.toThrow(/rerun without --project.*browser.*--no-login/);
    await expect(done).rejects.not.toThrow("cbp_revoked");
    expect(seen.codeBodies).toHaveLength(0);
    expect(seen.tokenCalls).toBe(0);
    expect(opened).toEqual([]);
  });

  it("logs in again when the saved token is rejected", async () => {
    const { url, seen } = await fakeServer({});
    const dir = repo();
    const { writeFileSync, mkdirSync } = await import("node:fs");
    mkdirSync(join(dir, ".local"), { recursive: true });
    writeFileSync(join(dir, ".local/cboard.pat"), "cbp_revoked\n");
    const fetchImpl = ((input: string, init?: RequestInit) =>
      input.includes("/mcp")
        ? Promise.resolve(new Response("{}", { status: 401 }))
        : fetch(input, init)) as typeof fetch;
    const c = clock();
    const result = await connectWithLogin({
      repo: dir,
      server: url,
      env: {},
      login: { fetchImpl, sleep: c.sleep, now: c.now, print: () => undefined, open: null },
    });
    expect(result.code).toBe(0);
    expect(seen.codeBodies).toHaveLength(1);
  });

  it("never sends an existing .cboard/token to a local server", async () => {
    const { url, seen } = await fakeServer({});
    const dir = repo();
    const { writeFileSync, mkdirSync } = await import("node:fs");
    mkdirSync(join(dir, ".cboard"), { recursive: true });
    writeFileSync(join(dir, ".cboard/token"), "cbp_hosted_secret\n");
    writeFileSync(
      join(dir, ".cboard.json"),
      JSON.stringify({ server: url, projectId: PROJECT, tokenFile: ".cboard/token" }),
    );
    const done = connectWithLogin({
      repo: dir,
      project: PROJECT,
      server: url,
      env: {},
      login: { fetchImpl: () => Promise.reject(new Error("must not send hosted token")) },
    });
    await expect(done).rejects.toThrow(/missing.*\.local\/cboard\.pat/);
    expect(seen.mcpTokens).toEqual([]);
  });

  it("rejects non-string and escaping tokenFile in .cboard.json even for localhost", async () => {
    const { writeFileSync } = await import("node:fs");
    const calls: string[] = [];
    const fetchImpl = ((input: string) => {
      calls.push(input);
      return Promise.reject(new Error("must not call network"));
    }) as typeof fetch;
    for (const bad of [123, null, "../../.ssh/id_rsa"]) {
      const dir = repo();
      writeFileSync(
        join(dir, ".cboard.json"),
        JSON.stringify({ server: "http://127.0.0.1:3847", projectId: PROJECT, tokenFile: bad }),
      );
      await expect(
        connectWithLogin({
          repo: dir,
          server: "http://127.0.0.1:3847",
          env: {},
          login: { fetchImpl },
        }),
      ).rejects.toThrow(ConnectError);
    }
    expect(calls).toEqual([]);
  });

  it("never sends a saved token to an untrusted hosted server", async () => {
    const dir = repo();
    const { writeFileSync, mkdirSync } = await import("node:fs");
    mkdirSync(join(dir, ".cboard"), { recursive: true });
    writeFileSync(join(dir, ".cboard/token"), "cbp_existing\n");
    const calls: string[] = [];
    const fetchImpl = ((input: string) => {
      calls.push(input);
      return Promise.reject(new Error("must not be called"));
    }) as typeof fetch;
    const result = await connectWithLogin({
      repo: dir,
      project: PROJECT,
      server: "https://untrusted.example",
      env: {},
      login: { fetchImpl },
    });
    expect(result.code).toBe(0);
    expect(calls).toEqual([]);
  });

  it("--no-login keeps the old behaviour: a missing project is an error, no network", async () => {
    const { url, seen } = await fakeServer({});
    await expect(
      connectWithLogin({ repo: repo(), server: url, env: {}, noLogin: true }),
    ).rejects.toThrow(ConnectError);
    expect(seen.codeBodies).toHaveLength(0);
  });

  describe("--renew (#245)", () => {
    const OLD = "cbp_OLDTOKENOLDTOKENOLDTOKENOLDTOKENOLDTOKEN1";
    async function connected(url: string, projectId = PROJECT) {
      const dir = repo();
      const { writeFileSync, mkdirSync } = await import("node:fs");
      mkdirSync(join(dir, ".local"), { recursive: true });
      writeFileSync(join(dir, ".local/cboard.pat"), `${OLD}\n`);
      writeFileSync(
        join(dir, ".cboard.json"),
        JSON.stringify({
          server: url,
          projectId,
          tokenFile: ".local/cboard.pat",
          tokenEnv: "CBOARD_PAT",
        }),
      );
      return dir;
    }
    const renewEnv = (url: string) => ({ CBOARD_API_PORT: new URL(url).port });
    const noTmp = async (dir: string) => {
      const { readdirSync } = await import("node:fs");
      expect(readdirSync(join(dir, ".local")).filter((f) => f.includes("tmp"))).toEqual([]);
    };

    it("runs the device login although the token is valid, then replaces the file", async () => {
      const { url, seen } = await fakeServer({ mcpProjects: [PROJECT] });
      const dir = await connected(url);
      const { done, printed } = login(url, dir, { renew: true, env: renewEnv(url) });
      const result = await done;
      expect(result.code).toBe(0);
      expect(seen.codeBodies).toHaveLength(1);
      expect(readFileSync(join(dir, ".local/cboard.pat"), "utf8").trim()).toBe(TOKEN);
      expect(seen.mcpTokens[0]).toBe(`Bearer ${TOKEN}`);
      expect(result.lines.join("\n")).toMatch(
        /Renewed: token saved to \.local\/cboard\.pat \(not shown\); expires 2027-01-01/,
      );
      expect([...printed, ...result.lines, ...result.warnings].join("\n")).not.toContain(TOKEN);
      await noTmp(dir);
    });

    it("keeps the old token when the server does not accept the new one", async () => {
      const { url } = await fakeServer({ mcpStatus: 401 });
      const dir = await connected(url);
      await expect(login(url, dir, { renew: true, env: renewEnv(url) }).done).rejects.toThrow();
      expect(readFileSync(join(dir, ".local/cboard.pat"), "utf8").trim()).toBe(OLD);
      await noTmp(dir);
    });

    it("refuses a project switch and keeps the old token", async () => {
      const { url } = await fakeServer({ mcpProjects: [PROJECT] });
      const dir = await connected(url, "99999999-2222-7333-8444-555555555555");
      const { done } = login(url, dir, { renew: true, env: renewEnv(url) });
      await expect(done).rejects.toThrow(/different project/);
      expect(readFileSync(join(dir, ".local/cboard.pat"), "utf8").trim()).toBe(OLD);
      await noTmp(dir);
    });

    it("rejects --renew with --project or --no-login before any network", async () => {
      const { url, seen } = await fakeServer({});
      const dir = await connected(url);
      await expect(login(url, dir, { renew: true, project: PROJECT }).done).rejects.toThrow(
        /--renew/,
      );
      await expect(login(url, dir, { renew: true, noLogin: true }).done).rejects.toThrow(/--renew/);
      expect(seen.codeBodies).toHaveLength(0);
    });

    it("warns when a custom tokenEnv variable shadows the renewed file", async () => {
      const { url } = await fakeServer({ mcpProjects: [PROJECT] });
      const dir = await connected(url);
      const { writeFileSync } = await import("node:fs");
      writeFileSync(
        join(dir, ".cboard.json"),
        JSON.stringify({ server: url, projectId: PROJECT, tokenEnv: "CBOARD_MY_PAT" }),
      );
      const result = await login(url, dir, {
        renew: true,
        env: { ...renewEnv(url), CBOARD_MY_PAT: "cbp_other" },
      }).done;
      expect(result.warnings.join("\n")).toMatch(/CBOARD_MY_PAT.*shadow/);
    });
  });

  describe("token source line (#245)", () => {
    const okFetch = (() =>
      Promise.resolve(
        new Response(
          JSON.stringify({
            result: {
              content: [{ type: "text", text: JSON.stringify({ data: [{ id: PROJECT }] }) }],
            },
          }),
          { status: 200 },
        ),
      )) as typeof fetch;
    async function withFile(rel = ".cboard/token") {
      const dir = repo();
      const { writeFileSync, mkdirSync } = await import("node:fs");
      const { dirname } = await import("node:path");
      mkdirSync(dirname(join(dir, rel)), { recursive: true });
      writeFileSync(join(dir, rel), "cbp_existing\n");
      return dir;
    }

    it("names $CBOARD_PAT when it supplied the accepted token", async () => {
      const result = await connectWithLogin({
        repo: repo(),
        project: PROJECT,
        server: "http://127.0.0.1:9",
        env: { CBOARD_PAT: "cbp_fromenv" },
        login: { fetchImpl: okFetch },
      });
      expect(result.lines[0]).toBe(
        "Token: using $CBOARD_PAT (accepted by the server); login skipped. To renew: connect --renew.",
      );
    });

    it("names the token file", async () => {
      const result = await connectWithLogin({
        repo: await withFile(".local/cboard.pat"),
        project: PROJECT,
        server: "http://127.0.0.1:9",
        env: {},
        login: { fetchImpl: okFetch },
      });
      expect(result.lines[0]).toContain("Token: using .local/cboard.pat (accepted by the server)");
    });

    it("says not checked for an untrusted server", async () => {
      const result = await connectWithLogin({
        repo: await withFile(),
        project: PROJECT,
        server: "https://untrusted.example",
        env: {},
        login: { fetchImpl: () => Promise.reject(new Error("no")) },
      });
      expect(result.lines[0]).toContain("Token: using .cboard/token (not checked");
    });
  });

  it("CLI: runs end to end without a TTY, never prints the token, exits 0", async () => {
    const { url } = await fakeServer({ steps: ["pending", "ok"], interval: 0 });
    const dir = repo();
    const child = spawn(
      process.execPath,
      [cli, "--repo", dir, "--server", url, "--no-hooks", "--no-agents", "--no-skill"],
      { env: { ...process.env, CBOARD_PAT: "" }, stdio: ["ignore", "pipe", "pipe"] },
    );
    let out = "";
    child.stdout.on("data", (c: Buffer) => (out += c.toString()));
    child.stderr.on("data", (c: Buffer) => (out += c.toString()));
    const code = await new Promise<number | null>((r) => child.on("close", r));
    expect(code).toBe(0);
    expect(out).toContain("ABCD-EFGH");
    expect(out).not.toContain(TOKEN);
    expect(readFileSync(join(dir, ".local/cboard.pat"), "utf8").trim()).toBe(TOKEN);
  });

  it("CLI: exits non-zero with the old-server message", async () => {
    const { url } = await fakeServer({ codeStatus: 404 });
    const child = spawn(process.execPath, [cli, "--repo", repo(), "--server", url], {
      env: { ...process.env, CBOARD_PAT: "" },
      stdio: ["ignore", "pipe", "pipe"],
    });
    let err = "";
    child.stderr.on("data", (c: Buffer) => (err += c.toString()));
    const code = await new Promise<number | null>((r) => child.on("close", r));
    expect(code).toBe(1);
    expect(err).toContain("does not support browser login");
  });
});
