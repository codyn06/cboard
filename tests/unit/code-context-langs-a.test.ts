import { describe, it, expect } from "vitest";
import { mkdtempSync, mkdirSync, writeFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { execFileSync } from "node:child_process";
import { extract } from "../../packages/code-context/src/extract.js";
import { loadGrammar } from "../../packages/code-context/src/adapters/grammar.js";

const pathOf = (key: string) => key.slice(key.indexOf(":", key.indexOf(":") + 1) + 1);

/** Extracts a one-commit fixture repo; returns `path#symbol -> [kind, exported]` and sorted import edges. */
async function run(files: Record<string, string>) {
  const root = mkdtempSync(join(tmpdir(), "cboard-langs-fixture-"));
  try {
    const git = (...args: string[]) =>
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
    git("init");
    git("remote", "add", "origin", "https://example.invalid/langs-fixture.git");
    for (const [path, content] of Object.entries(files)) {
      mkdirSync(dirname(join(root, path)), { recursive: true });
      writeFileSync(join(root, path), content);
    }
    git("add", "-A");
    git("commit", "-m", "fixture");
    const result = await extract(root);
    const symbols = Object.fromEntries(
      result.nodes
        .filter((n) => n.type === "symbol")
        .map((n) => [pathOf(n.clientKey), [n.properties.kind, n.properties.exported]]),
    );
    const imports = result.edges
      .filter((e) => e.type === "imports")
      .map((e) => `${pathOf(e.from)} -> ${pathOf(e.to)}`)
      .sort();
    return { symbols, imports, result };
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
}

describe("grammar load", () => {
  it.each(["go", "rust", "java", "c-sharp"])("loads the builtin %s grammar", async (name) => {
    expect(await loadGrammar({ builtin: name })).toBeDefined();
  });
});

describe("Go adapter", () => {
  it("extracts symbols and module-path imports", async () => {
    const { symbols, imports } = await run({
      "go.mod": "module example.com/app\n\ngo 1.22\n",
      "main.go": `package main

import (
	"fmt"
	"example.com/app/util"
	h "example.com/app/missing"
	"github.com/other/lib"
)

func main() { fmt.Println(util.Hello()) }
`,
      "util/util.go": `package util

type Server struct{}
type Doer interface{ Do() }
type Alias = int
const Max = 1
var count = 2

func Hello() string { return "" }
func helper() {}
func (s *Server) Start() {}
func (s Server) stop() {}
`,
      "util/more.go": "package util\n",
      "util/util_test.go": "package util\n",
    });
    expect(symbols).toEqual({
      "main.go#main": ["function_declaration", false],
      "util/util.go#Server": ["type_spec", true],
      "util/util.go#Doer": ["type_spec", true],
      "util/util.go#Alias": ["type_alias", true],
      "util/util.go#Max": ["const_spec", true],
      "util/util.go#count": ["var_spec", false],
      "util/util.go#Hello": ["function_declaration", true],
      "util/util.go#helper": ["function_declaration", false],
      "util/util.go#Server.Start": ["method_declaration", true],
      "util/util.go#Server.stop": ["method_declaration", false],
    });
    // Every non-test file of the package; stdlib, external and unknown module paths get nothing.
    expect(imports).toEqual(["main.go -> util/more.go", "main.go -> util/util.go"]);
  });
});

describe("Rust adapter", () => {
  it("extracts symbols and crate-local imports", async () => {
    const { symbols, imports } = await run({
      "Cargo.toml": '[package]\nname = "demo"\n',
      "src/lib.rs": `mod a;
pub mod b;
mod missing;
use crate::a::inner::thing;
use crate::b::{x, y};
use serde::Serialize;
use std::io;

pub struct S { v: i32 }
pub(crate) enum E { One }
pub trait T { fn t(&self); }
impl S { pub fn new() -> S { S { v: 1 } } fn hidden(&self) {} }
impl T for S { fn t(&self) {} }
pub mod inline { pub fn deep() {} }
const C: i32 = 1;
static ST: i32 = 2;
pub type Al = i32;
pub fn run() {}
`,
      "src/a.rs": "pub mod inner;\nuse super::b::x;\nuse self::inner::thing;\n",
      "src/a/inner.rs": "use super::super::b;\npub fn thing() {}\n",
      "src/b/mod.rs": "pub fn x() {}\npub fn y() {}\n",
    });
    expect(symbols).toMatchObject({
      "src/lib.rs#a": ["mod_item", false],
      "src/lib.rs#b": ["mod_item", true],
      "src/lib.rs#S": ["struct_item", true],
      "src/lib.rs#E": ["enum_item", true],
      "src/lib.rs#T": ["trait_item", true],
      "src/lib.rs#T.t": ["function_signature_item", false],
      "src/lib.rs#S.new": ["function_item", true],
      "src/lib.rs#S.hidden": ["function_item", false],
      "src/lib.rs#inline": ["mod_item", true],
      "src/lib.rs#inline.deep": ["function_item", true],
      "src/lib.rs#C": ["const_item", false],
      "src/lib.rs#ST": ["static_item", false],
      "src/lib.rs#Al": ["type_item", true],
      "src/lib.rs#run": ["function_item", true],
    });
    expect([...new Set(imports)]).toEqual(
      [
        "src/lib.rs -> src/a.rs",
        "src/lib.rs -> src/b/mod.rs",
        "src/lib.rs -> src/a/inner.rs",
        "src/a.rs -> src/a/inner.rs",
        "src/a.rs -> src/b/mod.rs",
        "src/a/inner.rs -> src/b/mod.rs",
      ].sort(),
    );
  });
});

describe("Java adapter", () => {
  it("extracts symbols and source-root-independent imports", async () => {
    const { symbols, imports } = await run({
      "src/main/java/com/acme/App.java": `package com.acme;

import com.acme.util.Helper;
import com.acme.util.*;
import com.acme.util.Helper.Nested;
import static com.acme.util.Helper.run;
import java.util.List;
import org.other.Thing;

public class App {
  public App() {}
  public void go() {}
  static int count() { return 1; }
  class Inner { public void q() {} }
}
interface Api { void call(); }
enum Mode { ON; void flip() {} }
record Pair(int a) { public int b() { return a; } }
`,
      "src/main/java/com/acme/util/Helper.java": "package com.acme.util;\npublic class Helper {}\n",
    });
    expect(symbols).toEqual({
      "src/main/java/com/acme/App.java#App": ["class_declaration", true],
      "src/main/java/com/acme/App.java#App.App": ["constructor_declaration", true],
      "src/main/java/com/acme/App.java#App.go": ["method_declaration", true],
      "src/main/java/com/acme/App.java#App.count": ["method_declaration", false],
      "src/main/java/com/acme/App.java#App.Inner": ["class_declaration", false],
      "src/main/java/com/acme/App.java#App.Inner.q": ["method_declaration", true],
      "src/main/java/com/acme/App.java#Api": ["interface_declaration", false],
      "src/main/java/com/acme/App.java#Api.call": ["method_declaration", true],
      "src/main/java/com/acme/App.java#Mode": ["enum_declaration", false],
      "src/main/java/com/acme/App.java#Mode.flip": ["method_declaration", false],
      "src/main/java/com/acme/App.java#Pair": ["record_declaration", false],
      "src/main/java/com/acme/App.java#Pair.b": ["method_declaration", true],
      "src/main/java/com/acme/util/Helper.java#Helper": ["class_declaration", true],
    });
    // Helper, the nested type and the static member all land on Helper.java; the edge list keeps one per statement.
    expect([...new Set(imports)]).toEqual([
      "src/main/java/com/acme/App.java -> src/main/java/com/acme/util/Helper.java",
    ]);
    expect(imports).toHaveLength(3);
  });
});

describe("C# adapter", () => {
  it("extracts symbols and namespace imports", async () => {
    const { symbols, imports } = await run({
      "src/App.cs": `using System;
using Acme.Util;
using static Acme.Util.Tools;
using T = Acme.Util.Tools;
using Acme.Shared;
using Missing.Ns;

namespace Acme.App {
  public class Program {
    public Program() {}
    public void Main() {}
    int Count { get; set; }
  }
  interface IRun { void Go(); }
  public struct Point { }
  enum Kind { A }
  public record Rec(int a);
}
`,
      "src/Tools.cs":
        "namespace Acme.Util { public static class Tools { public static void Run() {} } }\n",
      "src/Shared1.cs": "namespace Acme.Shared;\npublic class One { }\n",
      "src/Shared2.cs": "namespace Acme.Shared;\npublic class Two { }\n",
    });
    expect(symbols).toMatchObject({
      "src/App.cs#Program": ["class_declaration", true],
      "src/App.cs#Program.Program": ["constructor_declaration", true],
      "src/App.cs#Program.Main": ["method_declaration", true],
      "src/App.cs#Program.Count": ["property_declaration", false],
      "src/App.cs#IRun": ["interface_declaration", false],
      "src/App.cs#IRun.Go": ["method_declaration", true],
      "src/App.cs#Point": ["struct_declaration", true],
      "src/App.cs#Kind": ["enum_declaration", false],
      "src/App.cs#Rec": ["record_declaration", true],
      "src/Tools.cs#Tools": ["class_declaration", true],
      "src/Shared1.cs#One": ["class_declaration", true],
    });
    // Edges go to every file declaring the namespace; System and Missing.Ns declare nothing in the repo.
    expect([...new Set(imports)]).toEqual([
      "src/App.cs -> src/Shared1.cs",
      "src/App.cs -> src/Shared2.cs",
      "src/App.cs -> src/Tools.cs",
    ]);
  });
});
