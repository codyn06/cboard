import { describe, it, expect } from "vitest";
import { mkdtempSync, mkdirSync, writeFileSync, rmSync, readFileSync, copyFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { execFileSync } from "node:child_process";
import { extract } from "../../packages/code-context/src/extract.js";
import { readVendoredGrammar } from "../../packages/code-context/src/adapters/grammar.js";

// Modelled on example/roblox-game (Rojo project: shared, server and client trees).
const files: Record<string, string> = {
  "default.project.json": JSON.stringify({
    name: "game",
    tree: {
      $className: "DataModel",
      ReplicatedStorage: { Shared: { $path: "src/shared" } },
      ServerScriptService: { Server: { $path: "src/server" } },
      StarterPlayer: {
        StarterPlayerScripts: { Client: { $path: "src/client" } },
      },
    },
  }),
  "src/shared/Greeting.luau": `--!strict
export type Greeting = { text: string }
type Private = number
local Greeting = {}
local function clean(name: string): string
	return name
end
function Greeting.forPlayer(name: string): string
	return "Hello, " .. clean(name)
end
function Greeting:method() end
Greeting.arrow = function() end
local helper = function() end
return Greeting
`,
  "src/shared/Util.luau": `local Util = {}
function Util.id(x) return x end
return Util
`,
  "src/server/init.server.luau": `local ReplicatedStorage = game:GetService("ReplicatedStorage")
local Greeting = require(ReplicatedStorage.Shared.Greeting)
local Util = require(script.Helper)
print(Greeting.forPlayer("server"))
`,
  "src/server/Helper.luau": `local Util = require(game.ReplicatedStorage.Shared:WaitForChild("Util"))
local Self = require(script.Parent.Other)
local Missing = require(game:GetService("ReplicatedStorage").Missing.Thing)
local Dynamic = require(someFunction())
local Weird = require(workspace.Foo)
return {}
`,
  "src/server/Other.luau": `return {}
`,
  "src/client/init.client.luau": `local ReplicatedStorage = game:GetService("ReplicatedStorage")
local Shared = ReplicatedStorage:WaitForChild("Shared")
local Greeting = require(Shared:FindFirstChild("Greeting"))
local Neighbour = require("./Local")
local Up = require("../shared/Util")
return nil
`,
  "src/client/Local.luau": `return {}
`,
  "tools/script.lua": `local util = require("lib.util")
local nothing = require("lib.nothing")
local M = {}
function M.run() return util end
local function private() end
return M
`,
  "lib/util.lua": `local U = {}
function U.f() end
return U
`,
};

const fixtureRepo = () => {
  const root = mkdtempSync(join(tmpdir(), "cboard-lua-fixture-"));
  const run = (...args: string[]) =>
    execFileSync("git", args, {
      cwd: root,
      stdio: "ignore",
      env: {
        ...process.env,
        GIT_AUTHOR_NAME: "Fixture",
        GIT_AUTHOR_EMAIL: "fixture@example.invalid",
        GIT_COMMITTER_NAME: "Fixture",
        GIT_COMMITTER_EMAIL: "fixture@example.invalid",
      },
    });
  run("init");
  run("remote", "add", "origin", "https://example.invalid/lua-fixture.git");
  for (const [path, content] of Object.entries(files)) {
    mkdirSync(dirname(join(root, path)), { recursive: true });
    writeFileSync(join(root, path), content);
  }
  run("add", "-A");
  run("commit", "-m", "fixture");
  return root;
};

describe("Luau and Lua extraction", () => {
  it("extracts symbols and resolves requires through Rojo", async () => {
    const root = fixtureRepo();
    try {
      const result = await extract(root);
      expect(result.summary.parseErrors).toEqual([]);
      const nodePath = (clientKey: string) => clientKey.replace(/^code:[0-9a-f]+:/, "");
      const symbols = new Map(
        result.nodes
          .filter((n) => n.type === "symbol")
          .map((n) => [nodePath(n.clientKey), n.properties] as const),
      );
      const symbol = (name: string) => symbols.get(name);
      expect(symbol("src/shared/Greeting.luau#Greeting.forPlayer")).toMatchObject({
        kind: "function",
        exported: true,
      });
      expect(symbol("src/shared/Greeting.luau#Greeting:method")).toMatchObject({ exported: true });
      expect(symbol("src/shared/Greeting.luau#Greeting.arrow")).toMatchObject({
        kind: "function",
        exported: true,
      });
      expect(symbol("src/shared/Greeting.luau#clean")).toMatchObject({
        kind: "function",
        exported: false,
      });
      expect(symbol("src/shared/Greeting.luau#helper")).toMatchObject({
        kind: "function",
        exported: false,
      });
      expect(symbol("src/shared/Greeting.luau#Greeting")).toMatchObject({
        kind: "type",
        exported: true,
      });
      expect(symbol("src/shared/Greeting.luau#Private")).toMatchObject({
        kind: "type",
        exported: false,
      });
      expect(symbol("tools/script.lua#M.run")).toMatchObject({ exported: true });
      expect(symbol("tools/script.lua#private")).toMatchObject({ exported: false });

      const imports = result.edges
        .filter((e) => e.type === "imports")
        .map((e) => `${nodePath(e.from)} -> ${nodePath(e.to)}`)
        .sort();
      expect(imports).toEqual(
        [
          // game:GetService alias + .Shared.Greeting, from the server and the client init scripts
          "src/server/init.server.luau -> src/shared/Greeting.luau",
          "src/client/init.client.luau -> src/shared/Greeting.luau",
          // script.Child from an init script
          "src/server/init.server.luau -> src/server/Helper.luau",
          // game.X:WaitForChild
          "src/server/Helper.luau -> src/shared/Util.luau",
          // script.Parent.Name
          "src/server/Helper.luau -> src/server/Other.luau",
          // string requires
          "src/client/init.client.luau -> src/client/Local.luau",
          "src/client/init.client.luau -> src/shared/Util.luau",
          // plain Lua module path
          "tools/script.lua -> lib/util.lua",
        ].sort(),
      );
      // Unresolvable requires (unknown instance, call result, unmapped service, missing module) add no edge.
      expect(imports.filter((i) => i.startsWith("src/server/Helper.luau"))).toHaveLength(2);
      expect(imports.filter((i) => i.startsWith("tools/script.lua"))).toHaveLength(1);
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });
});

describe("vendored Luau and Lua grammars", () => {
  const sha: Record<string, string> = {
    luau: "f1647052518f2bdfae8e8c0b033ffdeca1193d69d11c78ba20f84c8374fd0fe3",
    lua: "6d95607fc7d78964cfdf065ccb1ba76be5ed217c5ec0d0a3cace13c59fa1ae43",
  };
  it("match their manifest sha256", () => {
    for (const language of Object.keys(sha))
      expect(readVendoredGrammar(language).length).toBeGreaterThan(0);
    const manifest = JSON.parse(
      readFileSync("packages/code-context/grammars/manifest.json", "utf8"),
    ) as { grammars: Record<string, { sha256: string }> };
    for (const [language, hash] of Object.entries(sha))
      expect(manifest.grammars[language]?.sha256).toBe(hash);
  });

  it("refuse a tampered file", () => {
    const dir = mkdtempSync(join(tmpdir(), "cboard-lua-grammar-"));
    try {
      copyFileSync("packages/code-context/grammars/manifest.json", join(dir, "manifest.json"));
      writeFileSync(join(dir, "tree-sitter-luau.wasm"), "tampered");
      expect(() => readVendoredGrammar("luau", dir)).toThrow(/sha256/);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });
});
