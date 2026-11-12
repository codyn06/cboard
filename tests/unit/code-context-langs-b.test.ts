import { describe, it, expect } from "vitest";
import { mkdtempSync, mkdirSync, writeFileSync, rmSync, readFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { execFileSync } from "node:child_process";
import { extract } from "../../packages/code-context/src/extract.js";
import { readVendoredGrammar } from "../../packages/code-context/src/adapters/grammar.js";
import { languageOf } from "../../packages/code-context/src/languages.js";

// One small fixture per language: symbols of the main kinds and imports that resolve (or must not).
const files: Record<string, string> = {
  // ---- C
  "src/main.c": `#include "util.h"
#include "config.h"
#include "api.h"
#include "missing.h"
#include <stdio.h>
struct Point { int x; };
typedef struct { int a; } Pair;
typedef struct Node { int v; } Node;
enum Color { RED };
static int helper(int a) { return a; }
int add(int a, int b) { return helper(a) + b; }
char *dup_str(const char *s) { return 0; }
`,
  "src/util.h": `#ifndef UTIL_H
#define UTIL_H
int util_add(int a, int b);
static inline int util_twice(int a) { return a * 2; }
typedef void (*callback)(int);
#endif
`,
  "config.h": `#define CONFIG 1
`,
  "include/api.h": `int api_call(void);
`,
  // ---- C++
  "cpp/shape.hpp": `#pragma once
namespace geo {
class Shape {
 public:
  int area();
  static int count() { return 1; }
};
struct P { int x; int get() const { return x; } };
enum class E { A };
using Alias = int;
}
`,
  "cpp/shape.cpp": `#include "shape.hpp"
#include <vector>
int geo::Shape::area() { return 0; }
static void local() {}
int main() { return 0; }
`,
  // ---- Ruby
  "lib/app.rb": `require_relative "helper"
require "json"
require "mylib"
require 'nothing_here'
module Util
  def self.build(x)
    x
  end

  class Inner < Base
    def run; end

    private

    def secret; end
  end
end
class Foo
  def initialize(a); end
  def pub; end
  protected
  def prot; end
  private def wrapped; end
end
def top; end
`,
  "lib/helper.rb": `module Helper
end
`,
  "lib/mylib.rb": `class MyLib
end
`,
  // ---- PHP
  "php/src/index.php": `<?php
namespace App\\Models;
require 'a.php';
require_once __DIR__ . '/lib/b.php';
include "missing.php";
include_once(__DIR__ . "/lib/c.php");
require $dynamic . '.php';
use Foo\\Bar;
function topfn() {}
interface Shape { public function area(); }
trait Loud { public function shout() {} }
class User implements Shape {
    public function area() {}
    private function hidden() {}
    protected function prot() {}
    function noMod() {}
}
`,
  "php/src/a.php": `<?php
function a() {}
`,
  "php/src/lib/b.php": `<?php
function b() {}
`,
  "php/src/lib/c.php": `<?php
function c() {}
`,
  // ---- Bash
  "scripts/main.sh": `#!/bin/bash
source ./lib.sh
. "common/util.sh"
. missing.sh
source "$DIR/dyn.sh"
greet() { echo hi; }
function other { echo; }
`,
  "scripts/lib.sh": `lib_fn() { :; }
`,
  "common/util.sh": `util_fn() { :; }
`,
  // ---- Kotlin
  "kotlin/src/main/kotlin/com/example/app/Main.kt": `package com.example.app

import com.example.util.Helper
import com.example.util.*
import com.example.util.Dup
import kotlin.collections.List as L

interface Greeter {
    fun greet(): String
}

class Service(val x: Int) : Greeter {
    override fun greet() = "hi"
    private fun secret() {}
    internal fun inner() {}

    companion object {
        fun create() = Service(1)
    }
}

object Registry {
    fun all() {}
}

enum class Color { RED }
private class Hidden
fun topLevel() {}
private fun privTop() {}
`,
  "kotlin/src/main/kotlin/com/example/util/Helper.kt": `package com.example.util

class Helper
`,
  "kotlin/src/main/kotlin/com/example/util/Dup.kt": `package com.example.util

class Dup
`,
  "kotlin/other/com/example/util/Dup.kt": `package com.example.util

class Dup
`,
  // ---- Swift
  "swift/Sources/App/Service.swift": `import Foundation
import struct Mod.Thing

public protocol Greeter {
    func greet() -> String
}

public class Service: Greeter {
    public init() {}
    public func greet() -> String { "hi" }
    func internalOne() {}
    private func secret() {}
    open func opened() {}
}

struct Point {
    var x: Int
    func norm() -> Int { x }
}

enum Color { case red }
extension Point { func extra() {} }
public extension Service { func more() {} }
func topLevel() {}
public func pub() {}
`,
};

const fixtureRepo = () => {
  const root = mkdtempSync(join(tmpdir(), "cboard-langs-b-"));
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
  run("remote", "add", "origin", "https://example.invalid/langs-b-fixture.git");
  for (const [path, content] of Object.entries(files)) {
    mkdirSync(dirname(join(root, path)), { recursive: true });
    writeFileSync(join(root, path), content);
  }
  run("add", "-A");
  run("commit", "-m", "fixture");
  return root;
};

const nodePath = (clientKey: string) => clientKey.replace(/^code:[0-9a-f]+:/, "");

describe("C/C++, Ruby, PHP, Bash, Kotlin and Swift extraction", () => {
  it("extracts symbols and resolves imports", async () => {
    const root = fixtureRepo();
    try {
      const result = await extract(root);
      expect(result.summary.parseErrors).toEqual([]);
      const symbols = result.nodes
        .filter((n) => n.type === "symbol")
        .map((n) => {
          const p = n.properties as { kind: string; exported: boolean };
          return `${nodePath(n.clientKey)} ${p.kind} ${p.exported ? "exported" : "internal"}`;
        })
        .sort();
      // A folder name selects that fixture folder; a pattern selects files at the repository root.
      const symbolsIn = (where: string | RegExp) =>
        typeof where === "string"
          ? symbols.filter((s) => s.startsWith(where + "/")).map((s) => s.slice(where.length + 1))
          : symbols.filter((s) => where.test(s));

      expect(symbolsIn(/^[^ ]*\.[ch]#/)).toEqual(
        [
          "include/api.h#api_call function exported",
          "src/main.c#Color enum exported",
          "src/main.c#Node typedef exported",
          "src/main.c#Pair typedef exported",
          "src/main.c#Point struct exported",
          "src/main.c#add function exported",
          "src/main.c#dup_str function exported",
          "src/main.c#helper function internal",
          "src/util.h#callback typedef exported",
          "src/util.h#util_add function exported",
          "src/util.h#util_twice function internal",
        ].sort(),
      );
      expect(symbolsIn("cpp")).toEqual(
        [
          "shape.cpp#geo.Shape.area function exported",
          "shape.cpp#local function internal",
          "shape.cpp#main function exported",
          "shape.hpp#geo namespace exported",
          "shape.hpp#geo.Alias typedef exported",
          "shape.hpp#geo.E enum exported",
          "shape.hpp#geo.P struct exported",
          "shape.hpp#geo.P.get method exported",
          "shape.hpp#geo.Shape class exported",
          "shape.hpp#geo.Shape.count method exported",
        ].sort(),
      );
      expect(symbolsIn(/^[^ ]*\.rb#/)).toEqual(
        [
          "lib/app.rb#Foo class exported",
          "lib/app.rb#Foo.initialize method internal",
          "lib/app.rb#Foo.prot method internal",
          "lib/app.rb#Foo.pub method exported",
          "lib/app.rb#Foo.wrapped method internal",
          "lib/app.rb#Util module exported",
          "lib/app.rb#Util.Inner class exported",
          "lib/app.rb#Util.Inner.run method exported",
          "lib/app.rb#Util.Inner.secret method internal",
          "lib/app.rb#Util.build singleton_method exported",
          "lib/app.rb#top method exported",
          "lib/helper.rb#Helper module exported",
          "lib/mylib.rb#MyLib class exported",
        ].sort(),
      );
      expect(symbolsIn("php")).toEqual(
        [
          "src/a.php#a function_definition exported",
          "src/index.php#App\\Models namespace_definition exported",
          "src/index.php#Loud trait_declaration exported",
          "src/index.php#Loud.shout method_declaration exported",
          "src/index.php#Shape interface_declaration exported",
          "src/index.php#Shape.area method_declaration exported",
          "src/index.php#User class_declaration exported",
          "src/index.php#User.area method_declaration exported",
          "src/index.php#User.hidden method_declaration internal",
          "src/index.php#User.noMod method_declaration exported",
          "src/index.php#User.prot method_declaration internal",
          "src/index.php#topfn function_definition exported",
          "src/lib/b.php#b function_definition exported",
          "src/lib/c.php#c function_definition exported",
        ].sort(),
      );
      expect(symbolsIn(/^[^ ]*\.sh#/)).toEqual(
        [
          "common/util.sh#util_fn function_definition exported",
          "scripts/lib.sh#lib_fn function_definition exported",
          "scripts/main.sh#greet function_definition exported",
          "scripts/main.sh#other function_definition exported",
        ].sort(),
      );
      const kt = "src/main/kotlin/com/example/app/Main.kt";
      expect(symbolsIn("kotlin").filter((s) => s.startsWith(kt))).toEqual(
        [
          `${kt}#Color enum exported`,
          `${kt}#Greeter interface exported`,
          `${kt}#Greeter.greet method exported`,
          `${kt}#Hidden class internal`,
          `${kt}#Registry object exported`,
          `${kt}#Registry.all method exported`,
          `${kt}#Service class exported`,
          `${kt}#Service.create method exported`,
          `${kt}#Service.greet method exported`,
          `${kt}#Service.inner method internal`,
          `${kt}#Service.secret method internal`,
          `${kt}#privTop function internal`,
          `${kt}#topLevel function exported`,
        ].sort(),
      );
      expect(symbolsIn("swift")).toEqual(
        [
          "Sources/App/Service.swift#Color enum internal",
          "Sources/App/Service.swift#Greeter protocol exported",
          "Sources/App/Service.swift#Greeter.greet method exported",
          "Sources/App/Service.swift#Point struct internal",
          "Sources/App/Service.swift#Point.extra method internal",
          "Sources/App/Service.swift#Point.norm method internal",
          "Sources/App/Service.swift#Service class exported",
          "Sources/App/Service.swift#Service.greet method exported",
          "Sources/App/Service.swift#Service.internalOne method internal",
          "Sources/App/Service.swift#Service.more method exported",
          "Sources/App/Service.swift#Service.opened method exported",
          "Sources/App/Service.swift#Service.secret method internal",
          "Sources/App/Service.swift#pub function exported",
          "Sources/App/Service.swift#topLevel function internal",
        ].sort(),
      );

      const imports = result.edges
        .filter((e) => e.type === "imports")
        .map((e) => `${nodePath(e.from)} -> ${nodePath(e.to)}`)
        .sort();
      expect(imports).toEqual(
        [
          // C: next to the file, repository root, include/ ; <stdio.h> and a missing header add nothing
          "src/main.c -> src/util.h",
          "src/main.c -> config.h",
          "src/main.c -> include/api.h",
          "cpp/shape.cpp -> cpp/shape.hpp",
          // Ruby: require_relative, and require through lib/
          "lib/app.rb -> lib/helper.rb",
          "lib/app.rb -> lib/mylib.rb",
          // PHP: literal, __DIR__ concatenation, parenthesised include_once
          "php/src/index.php -> php/src/a.php",
          "php/src/index.php -> php/src/lib/b.php",
          "php/src/index.php -> php/src/lib/c.php",
          // Bash: relative to the script, then the repository root
          "scripts/main.sh -> scripts/lib.sh",
          "scripts/main.sh -> common/util.sh",
          // Kotlin: unique path suffix; star, ambiguous (Dup) and external imports add nothing
          "kotlin/src/main/kotlin/com/example/app/Main.kt -> kotlin/src/main/kotlin/com/example/util/Helper.kt",
        ].sort(),
      );
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });
});

describe("language mappings", () => {
  it("maps C and C++ extensions", () => {
    expect(languageOf("a.c")).toBe("c");
    expect(languageOf("a.h")).toBe("c");
    for (const ext of ["cpp", "cc", "cxx", "hpp", "hh"]) expect(languageOf(`a.${ext}`)).toBe("cpp");
  });
});

describe("vendored C, Kotlin and Swift grammars", () => {
  const sha: Record<string, string> = {
    c: "c852c2a85ebf2beb636aa3b0ef7f7e70458684d74f6741b20dcb296885bed9f9",
    kotlin: "7009d69453bc8735e438b2818a633efb21c88f99782769abba60dffedfab73f7",
    swift: "0258a7ef17303a8079ffe0748b3583d59656b5c3e8653fca7b6451b3e6689eb2",
  };
  it("match their manifest sha256", () => {
    const manifest = JSON.parse(
      readFileSync("packages/code-context/grammars/manifest.json", "utf8"),
    ) as { grammars: Record<string, { sha256: string; licence: string }> };
    for (const [language, hash] of Object.entries(sha)) {
      expect(readVendoredGrammar(language).length).toBeGreaterThan(0);
      expect(manifest.grammars[language]?.sha256).toBe(hash);
      const licence = /\((LICENSES\/[^)]+)\)/.exec(manifest.grammars[language]?.licence ?? "")?.[1];
      expect(licence && readFileSync(`packages/code-context/grammars/${licence}`, "utf8")).toMatch(
        /MIT/,
      );
    }
  });
});
