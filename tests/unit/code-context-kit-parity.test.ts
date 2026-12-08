import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import {
  DEFAULT_SERVER,
  DEFAULT_TOKEN_ENV,
  resolveSync,
} from "../../packages/code-context/src/cli.js";
import * as kit from "../../scripts/cboard-kit/config.js";

// The sync CLI and the connect kit each carry the server and token rules; this keeps them equal
// until they merge into one module (#119).
const id = "019a4000-0000-7000-8000-000000000011";
const dirs: string[] = [];
const saved = { ...process.env };
const clearCboard = () => {
  for (const key of Object.keys(process.env))
    if (key.startsWith("CBOARD_")) Reflect.deleteProperty(process.env, key);
};
afterEach(() => {
  clearCboard();
  Object.assign(process.env, saved);
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});

function repo(config: Record<string, unknown> | null, file?: string) {
  const dir = mkdtempSync(join(tmpdir(), "cboard-parity-"));
  dirs.push(dir);
  if (config)
    writeFileSync(join(dir, ".cboard.json"), JSON.stringify({ projectId: id, ...config }));
  if (file !== undefined) {
    mkdirSync(join(dir, ".cboard"));
    writeFileSync(join(dir, ".cboard", "token"), file);
  }
  return dir;
}

const HOSTED_SERVER = "https://cboard.example.com";
const TRUSTED = { CBOARD_TRUSTED_SERVERS: HOSTED_SERVER };

describe("sync and the connect kit agree", () => {
  it("name the same default server and token variable", () => {
    expect(DEFAULT_SERVER).toBe(kit.DEFAULT_SERVER);
    expect(DEFAULT_TOKEN_ENV).toBe(kit.DEFAULT_TOKEN_ENV);
  });

  const fixtures: [string, Record<string, unknown>, string | undefined, Record<string, string>][] =
    [
      [
        "global PAT plus a file",
        { server: HOSTED_SERVER },
        "cbp_file\n",
        { ...TRUSTED, CBOARD_PAT: "cbp_global" },
      ],
      [
        "custom tokenEnv set",
        { server: HOSTED_SERVER, tokenEnv: "CBOARD_MY_PAT" },
        "cbp_file",
        { ...TRUSTED, CBOARD_PAT: "cbp_global", CBOARD_MY_PAT: "cbp_custom" },
      ],
      [
        "custom tokenEnv unset",
        { server: HOSTED_SERVER, tokenEnv: "CBOARD_MY_PAT" },
        "cbp_file",
        { ...TRUSTED, CBOARD_PAT: "cbp_global" },
      ],
      ["no file", { server: HOSTED_SERVER }, undefined, { ...TRUSTED, CBOARD_PAT: "cbp_global" }],
      [
        "whitespace-only file",
        { server: HOSTED_SERVER },
        "  \n",
        { ...TRUSTED, CBOARD_PAT: "cbp_global" },
      ],
    ];
  it.each(fixtures)("choose the same token: %s", (_name, config, file, env) => {
    const dir = repo(config, file);
    const expected = kit.readToken(kit.resolveConfig(env, dir), env);
    clearCboard();
    Object.assign(process.env, env);
    expect(resolveSync({}, dir).token).toBe(expected);
  });

  it("choose the same default server without .cboard.json", () => {
    clearCboard();
    const dir = repo(null);
    expect(kit.resolveConfig({}, dir).api).toBe(DEFAULT_SERVER);
    process.env.CBOARD_PAT = "x";
    expect(resolveSync({ project: id }, dir).server).toBe(DEFAULT_SERVER);
  });
});
