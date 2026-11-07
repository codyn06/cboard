import { spawnSync } from "node:child_process";
import {
  chmodSync,
  existsSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import {
  parsePort,
  rolesSqlTemplate,
  splitParts,
  writeSecretFile,
} from "../../scripts/supabase/lib.js";

let dir: string;
let ca: string;

beforeAll(() => {
  dir = mkdtempSync(path.join(tmpdir(), "cboard-sb-cli-"));
  ca = path.join(dir, "ca.crt");
  writeFileSync(ca, "not a real certificate");
});

afterAll(() => {
  rmSync(dir, { recursive: true });
});

function run(script: string, env: Record<string, string>, ...args: string[]) {
  return spawnSync(process.execPath, [`scripts/supabase/${script}`, ...args], {
    env: { ...process.env, CBOARD_SUPABASE_LOCAL_DIR: dir, ...env },
    encoding: "utf8",
    windowsHide: true,
  });
}

const goodEnv = () => ({
  SUPABASE_PROJECT_REF: "abcdefghijklmnopqrst",
  SUPABASE_POOLER_HOST: "aws-0-eu-west-1.pooler.supabase.com",
  SUPABASE_CA_CERT: ca,
});

describe("supabase helper scripts", () => {
  it("parses the pooler port strictly", () => {
    expect(parsePort(undefined)).toBe(5432);
    expect(parsePort("6543")).toBe(6543);
    for (const bad of ["0", "65536", "54x2", "-1", "5432.5", " 5432"]) {
      expect(() => parsePort(bad)).toThrow(/1 to 65535/);
    }
  });

  it("writes secret files with mode 0600, also over an existing file", () => {
    const file = path.join(dir, "secret.txt");
    writeFileSync(file, "old");
    chmodSync(file, 0o644);
    writeSecretFile(file, "new");
    expect(readFileSync(file, "utf8")).toBe("new");
    // Windows has no POSIX mode bits; the file relies on the user profile ACL there.
    if (process.platform !== "win32") expect(statSync(file).mode & 0o777).toBe(0o600);
  });

  it("splits the roles SQL into three independently runnable parts", () => {
    const parts = splitParts(rolesSqlTemplate());
    expect(Object.keys(parts)).toEqual(["01a-roles", "01b-create-database", "01c-database-grants"]);
    expect(parts["01b-create-database"]).toMatch(
      /^(--.*\n)*CREATE DATABASE cboard OWNER cboard_migrator;\n$/,
    );
    expect(parts["01c-database-grants"]).toContain("pg_auth_members");
  });

  it("generate-secrets then render-sql write the 0600 files and print no plaintext", () => {
    const generated = run("generate-secrets.js", {});
    expect(generated.status).toBe(0);
    const secrets = JSON.parse(readFileSync(path.join(dir, "supabase-roles.json"), "utf8")) as {
      migrator: { password: string };
      runtime: { password: string };
      sessionSecret: string;
    };
    for (const plain of [
      secrets.migrator.password,
      secrets.runtime.password,
      secrets.sessionSecret,
    ]) {
      expect(generated.stdout + generated.stderr).not.toContain(plain);
    }
    expect(run("generate-secrets.js", {}).status).toBe(1); // refuses to overwrite
    const rendered = run("render-sql.js", {});
    expect(rendered.status).toBe(0);
    for (const name of [
      "supabase-01a-roles.sql",
      "supabase-01b-create-database.sql",
      "supabase-01c-database-grants.sql",
      "supabase-01-roles-and-database.sql",
    ]) {
      expect(existsSync(path.join(dir, name))).toBe(true);
    }
    expect(readFileSync(path.join(dir, "supabase-01a-roles.sql"), "utf8")).not.toContain("{{");
  });

  it("migrate.js --dry-run validates inputs, masks passwords and writes nothing", () => {
    const before = readdirSync(dir).sort();
    const result = run("migrate.js", goodEnv(), "--dry-run");
    expect(result.status).toBe(0);
    expect(result.stdout).toContain("***");
    expect(result.stdout).not.toMatch(/cboard_migrator\.[a-z0-9]+:[^*]/);
    expect(readdirSync(dir).sort()).toEqual(before);
    expect(existsSync(path.join(dir, "supabase-migrator-url.txt"))).toBe(false);
  });

  it("migrate.js fails with short messages, no stack trace and no URL", () => {
    const badPort = run("migrate.js", { ...goodEnv(), SUPABASE_POOLER_PORT: "99999" }, "--dry-run");
    expect(badPort.status).toBe(1);
    expect(badPort.stderr).toContain("SUPABASE_POOLER_PORT");
    const noEnv = run("migrate.js", { ...goodEnv(), SUPABASE_PROJECT_REF: "" }, "--dry-run");
    expect(noEnv.status).toBe(1);
    expect(noEnv.stderr).toContain("SUPABASE_PROJECT_REF");
    const plain = run(
      "migrate.js",
      { ...goodEnv(), CBOARD_SUPABASE_LOCAL_DIR: path.join(dir, "none") },
      "--dry-run",
    );
    expect(plain.status).toBe(1);
    expect(plain.stderr).toContain("npm run supabase:secrets");
    for (const r of [badPort, noEnv, plain]) {
      expect(r.stderr).not.toMatch(/\n\s+at /);
      expect(r.stderr).not.toContain("postgres://");
    }
  });

  // CI: inputs come only from the environment; nothing is read from or written to .local/.
  const ciPassword = "ci-secret-Pa55word";
  const ciEnv = () => ({
    ...goodEnv(),
    SUPABASE_MIGRATOR_PASSWORD: ciPassword,
    CBOARD_SUPABASE_LOCAL_DIR: path.join(dir, "ci-must-not-exist"),
  });

  it("migrate-ci.js --dry-run needs no .local/ files, masks the password and writes nothing", () => {
    const before = readdirSync(dir).sort();
    const result = run("migrate-ci.js", ciEnv(), "--dry-run");
    expect(result.status).toBe(0);
    expect(result.stdout).toContain("cboard_migrator.abcdefghijklmnopqrst:***@");
    expect(result.stdout).not.toContain("cboard_runtime");
    expect(result.stdout + result.stderr).not.toContain(ciPassword);
    expect(readdirSync(dir).sort()).toEqual(before);
    expect(existsSync(path.join(dir, "ci-must-not-exist"))).toBe(false);
  });

  it("migrate-ci.js fails with short messages when an input is missing or wrong", () => {
    const cases = [
      [{ SUPABASE_MIGRATOR_PASSWORD: "" }, "SUPABASE_MIGRATOR_PASSWORD"],
      [{ SUPABASE_PROJECT_REF: "" }, "SUPABASE_PROJECT_REF"],
      [{ SUPABASE_POOLER_HOST: "db.example.com" }, "pooler"],
      [{ SUPABASE_CA_CERT: path.join(dir, "missing.crt") }, "SUPABASE_CA_CERT"],
    ] as const;
    for (const [override, message] of cases) {
      const r = run("migrate-ci.js", { ...ciEnv(), ...override }, "--dry-run");
      expect(r.status).toBe(1);
      expect(r.stderr).toContain(message);
      expect(r.stderr).not.toMatch(/\n\s+at /);
      expect(r.stderr).not.toContain("postgres://");
      expect(r.stdout + r.stderr).not.toContain(ciPassword);
    }
  });
});
