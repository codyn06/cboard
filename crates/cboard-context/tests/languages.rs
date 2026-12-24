//! Per-language symbols and imports. Ported from tests/unit/code-context-langs-a.test.ts,
//! code-context-langs-b.test.ts, code-context-lua.test.ts and code-context-python.test.ts.

mod common;

use std::collections::BTreeMap;

use common::{dedup, imports, repo, run, sorted, symbols, text_files};
use serde_json::json;

fn expect_subset(actual: &BTreeMap<String, (String, bool)>, expected: &[(&str, &str, bool)]) {
    for (key, kind, exported) in expected {
        assert_eq!(
            actual.get(*key),
            Some(&(kind.to_string(), *exported)),
            "{key} in {actual:#?}"
        );
    }
}

fn expect_exact(actual: &BTreeMap<String, (String, bool)>, expected: &[(&str, &str, bool)]) {
    let want: BTreeMap<String, (String, bool)> = expected
        .iter()
        .map(|(k, kind, e)| (k.to_string(), (kind.to_string(), *e)))
        .collect();
    assert_eq!(actual, &want);
}

#[test]
fn go_adapter_extracts_symbols_and_module_path_imports() {
    let dir = repo(
        Some("https://example.invalid/langs-fixture.git"),
        text_files(&[
            ("go.mod", "module example.com/app\n\ngo 1.22\n"),
            (
                "main.go",
                "package main\n\nimport (\n\t\"fmt\"\n\t\"example.com/app/util\"\n\th \"example.com/app/missing\"\n\t\"github.com/other/lib\"\n)\n\nfunc main() { fmt.Println(util.Hello()) }\n",
            ),
            (
                "util/util.go",
                "package util\n\ntype Server struct{}\ntype Doer interface{ Do() }\ntype Alias = int\nconst Max = 1\nvar count = 2\n\nfunc Hello() string { return \"\" }\nfunc helper() {}\nfunc (s *Server) Start() {}\nfunc (s Server) stop() {}\n",
            ),
            ("util/more.go", "package util\n"),
            ("util/util_test.go", "package util\n"),
        ]),
    );
    let result = run(dir.path());
    expect_exact(
        &symbols(&result),
        &[
            ("main.go#main", "function_declaration", false),
            ("util/util.go#Server", "type_spec", true),
            ("util/util.go#Doer", "type_spec", true),
            ("util/util.go#Alias", "type_alias", true),
            ("util/util.go#Max", "const_spec", true),
            ("util/util.go#count", "var_spec", false),
            ("util/util.go#Hello", "function_declaration", true),
            ("util/util.go#helper", "function_declaration", false),
            ("util/util.go#Server.Start", "method_declaration", true),
            ("util/util.go#Server.stop", "method_declaration", false),
        ],
    );
    // Every non-test file of the package; stdlib, external and unknown module paths get nothing.
    assert_eq!(
        imports(&result),
        ["main.go -> util/more.go", "main.go -> util/util.go"]
    );
}

#[test]
fn rust_adapter_extracts_symbols_and_crate_local_imports() {
    let dir = repo(
        Some("https://example.invalid/langs-fixture.git"),
        text_files(&[
            ("Cargo.toml", "[package]\nname = \"demo\"\n"),
            (
                "src/lib.rs",
                "mod a;\npub mod b;\nmod missing;\nuse crate::a::inner::thing;\nuse crate::b::{x, y};\nuse serde::Serialize;\nuse std::io;\n\npub struct S { v: i32 }\npub(crate) enum E { One }\npub trait T { fn t(&self); }\nimpl S { pub fn new() -> S { S { v: 1 } } fn hidden(&self) {} }\nimpl T for S { fn t(&self) {} }\npub mod inline { pub fn deep() {} }\nconst C: i32 = 1;\nstatic ST: i32 = 2;\npub type Al = i32;\npub fn run() {}\n",
            ),
            ("src/a.rs", "pub mod inner;\nuse super::b::x;\nuse self::inner::thing;\n"),
            ("src/a/inner.rs", "use super::super::b;\npub fn thing() {}\n"),
            ("src/b/mod.rs", "pub fn x() {}\npub fn y() {}\n"),
        ]),
    );
    let result = run(dir.path());
    expect_subset(
        &symbols(&result),
        &[
            ("src/lib.rs#a", "mod_item", false),
            ("src/lib.rs#b", "mod_item", true),
            ("src/lib.rs#S", "struct_item", true),
            ("src/lib.rs#E", "enum_item", true),
            ("src/lib.rs#T", "trait_item", true),
            ("src/lib.rs#T.t", "function_signature_item", false),
            ("src/lib.rs#S.new", "function_item", true),
            ("src/lib.rs#S.hidden", "function_item", false),
            ("src/lib.rs#inline", "mod_item", true),
            ("src/lib.rs#inline.deep", "function_item", true),
            ("src/lib.rs#C", "const_item", false),
            ("src/lib.rs#ST", "static_item", false),
            ("src/lib.rs#Al", "type_item", true),
            ("src/lib.rs#run", "function_item", true),
        ],
    );
    assert_eq!(
        dedup(imports(&result)),
        sorted(&[
            "src/lib.rs -> src/a.rs",
            "src/lib.rs -> src/b/mod.rs",
            "src/lib.rs -> src/a/inner.rs",
            "src/a.rs -> src/a/inner.rs",
            "src/a.rs -> src/b/mod.rs",
            "src/a/inner.rs -> src/b/mod.rs",
        ])
    );
}

#[test]
fn rust_adapter_resolves_workspace_crate_names() {
    let dir = repo(
        Some("https://example.invalid/langs-fixture.git"),
        text_files(&[
            ("Cargo.toml", "[workspace]\nmembers = [\"crates/*\"]\n"),
            ("crates/my-core/Cargo.toml", "[package]\nname = \"my-core\" # the core\n"),
            ("crates/my-core/src/lib.rs", "pub mod scene;\n"),
            ("crates/my-core/src/scene.rs", "pub struct S;\n"),
            ("crates/my-core/tests/it.rs", "use my_core::scene::S;\n"),
            ("crates/other/Cargo.toml", "[package]\nname = \"other\"\n[lib]\nname = \"renamed\"\npath = \"lib/root.rs\"\n"),
            ("crates/other/lib/root.rs", ""),
            ("crates/app/Cargo.toml", "[package]\nname = \"app\"\n"),
            // `local` is a module here, not the crate of that name; `twin` names two crates.
            ("crates/app/src/main.rs", "mod local;\nuse ::my_core::{scene};\nuse my_core;\nuse renamed::X;\nuse other::X;\nuse local::y;\nuse twin::z;\nuse serde::Serialize;\n"),
            ("crates/app/src/local.rs", ""),
            ("crates/local/Cargo.toml", "[package]\nname = \"local\"\n"),
            ("crates/local/src/lib.rs", ""),
            ("a/Cargo.toml", "[package]\nname = \"twin\"\n"),
            ("a/src/lib.rs", ""),
            ("b/Cargo.toml", "[package]\nname = \"twin\"\n"),
            ("b/src/lib.rs", ""),
        ]),
    );
    assert_eq!(
        dedup(imports(&run(dir.path()))),
        sorted(&[
            "crates/my-core/src/lib.rs -> crates/my-core/src/scene.rs",
            "crates/my-core/tests/it.rs -> crates/my-core/src/scene.rs",
            "crates/app/src/main.rs -> crates/app/src/local.rs",
            "crates/app/src/main.rs -> crates/my-core/src/scene.rs",
            "crates/app/src/main.rs -> crates/my-core/src/lib.rs",
            "crates/app/src/main.rs -> crates/other/lib/root.rs",
        ])
    );
}

#[test]
fn java_adapter_extracts_symbols_and_source_root_independent_imports() {
    let app = "package com.acme;\n\nimport com.acme.util.Helper;\nimport com.acme.util.*;\nimport com.acme.util.Helper.Nested;\nimport static com.acme.util.Helper.run;\nimport java.util.List;\nimport org.other.Thing;\n\npublic class App {\n  public App() {}\n  public void go() {}\n  static int count() { return 1; }\n  class Inner { public void q() {} }\n}\ninterface Api { void call(); }\nenum Mode { ON; void flip() {} }\nrecord Pair(int a) { public int b() { return a; } }\n";
    let dir = repo(
        Some("https://example.invalid/langs-fixture.git"),
        text_files(&[
            ("src/main/java/com/acme/App.java", app),
            (
                "src/main/java/com/acme/util/Helper.java",
                "package com.acme.util;\npublic class Helper {}\n",
            ),
        ]),
    );
    let result = run(dir.path());
    let p = "src/main/java/com/acme/App.java";
    let k = |s: &str| format!("{p}#{s}");
    let owned: Vec<(String, &str, bool)> = vec![
        (k("App"), "class_declaration", true),
        (k("App.App"), "constructor_declaration", true),
        (k("App.go"), "method_declaration", true),
        (k("App.count"), "method_declaration", false),
        (k("App.Inner"), "class_declaration", false),
        (k("App.Inner.q"), "method_declaration", true),
        (k("Api"), "interface_declaration", false),
        (k("Api.call"), "method_declaration", true),
        (k("Mode"), "enum_declaration", false),
        (k("Mode.flip"), "method_declaration", false),
        (k("Pair"), "record_declaration", false),
        (k("Pair.b"), "method_declaration", true),
        (
            "src/main/java/com/acme/util/Helper.java#Helper".to_string(),
            "class_declaration",
            true,
        ),
    ];
    let expected: Vec<(&str, &str, bool)> =
        owned.iter().map(|(a, b, c)| (a.as_str(), *b, *c)).collect();
    expect_exact(&symbols(&result), &expected);
    // Helper, the nested type and the static member all land on Helper.java; one edge per statement.
    let found = imports(&result);
    assert_eq!(
        dedup(found.clone()),
        ["src/main/java/com/acme/App.java -> src/main/java/com/acme/util/Helper.java"]
    );
    assert_eq!(found.len(), 3);
}

#[test]
fn csharp_adapter_extracts_symbols_and_namespace_imports() {
    let app = "using System;\nusing Acme.Util;\nusing static Acme.Util.Tools;\nusing T = Acme.Util.Tools;\nusing Acme.Shared;\nusing Missing.Ns;\n\nnamespace Acme.App {\n  public class Program {\n    public Program() {}\n    public void Main() {}\n    int Count { get; set; }\n  }\n  interface IRun { void Go(); }\n  public struct Point { }\n  enum Kind { A }\n  public record Rec(int a);\n}\n";
    let dir = repo(
        Some("https://example.invalid/langs-fixture.git"),
        text_files(&[
            ("src/App.cs", app),
            (
                "src/Tools.cs",
                "namespace Acme.Util { public static class Tools { public static void Run() {} } }\n",
            ),
            ("src/Shared1.cs", "namespace Acme.Shared;\npublic class One { }\n"),
            ("src/Shared2.cs", "namespace Acme.Shared;\npublic class Two { }\n"),
        ]),
    );
    let result = run(dir.path());
    expect_subset(
        &symbols(&result),
        &[
            ("src/App.cs#Program", "class_declaration", true),
            (
                "src/App.cs#Program.Program",
                "constructor_declaration",
                true,
            ),
            ("src/App.cs#Program.Main", "method_declaration", true),
            ("src/App.cs#Program.Count", "property_declaration", false),
            ("src/App.cs#IRun", "interface_declaration", false),
            ("src/App.cs#IRun.Go", "method_declaration", true),
            ("src/App.cs#Point", "struct_declaration", true),
            ("src/App.cs#Kind", "enum_declaration", false),
            ("src/App.cs#Rec", "record_declaration", true),
            ("src/Tools.cs#Tools", "class_declaration", true),
            ("src/Shared1.cs#One", "class_declaration", true),
        ],
    );
    // Edges go to every file declaring the namespace; System and Missing.Ns declare nothing here.
    assert_eq!(
        dedup(imports(&result)),
        [
            "src/App.cs -> src/Shared1.cs",
            "src/App.cs -> src/Shared2.cs",
            "src/App.cs -> src/Tools.cs",
        ]
    );
}

// ---- C/C++, Ruby, PHP, Bash, Kotlin and Swift (code-context-langs-b.test.ts) -------------------

const LANGS_B: &[(&str, &str)] = &[
    ("src/main.c", "#include \"util.h\"\n#include \"config.h\"\n#include \"api.h\"\n#include \"missing.h\"\n#include <stdio.h>\nstruct Point { int x; };\ntypedef struct { int a; } Pair;\ntypedef struct Node { int v; } Node;\nenum Color { RED };\nstatic int helper(int a) { return a; }\nint add(int a, int b) { return helper(a) + b; }\nchar *dup_str(const char *s) { return 0; }\n"),
    ("src/util.h", "#ifndef UTIL_H\n#define UTIL_H\nint util_add(int a, int b);\nstatic inline int util_twice(int a) { return a * 2; }\ntypedef void (*callback)(int);\n#endif\n"),
    ("config.h", "#define CONFIG 1\n"),
    ("include/api.h", "int api_call(void);\n"),
    ("cpp/shape.hpp", "#pragma once\nnamespace geo {\nclass Shape {\n public:\n  int area();\n  static int count() { return 1; }\n};\nstruct P { int x; int get() const { return x; } };\nenum class E { A };\nusing Alias = int;\n}\n"),
    ("cpp/shape.cpp", "#include \"shape.hpp\"\n#include <vector>\nint geo::Shape::area() { return 0; }\nstatic void local() {}\nint main() { return 0; }\n"),
    ("lib/app.rb", "require_relative \"helper\"\nrequire \"json\"\nrequire \"mylib\"\nrequire 'nothing_here'\nmodule Util\n  def self.build(x)\n    x\n  end\n\n  class Inner < Base\n    def run; end\n\n    private\n\n    def secret; end\n  end\nend\nclass Foo\n  def initialize(a); end\n  def pub; end\n  protected\n  def prot; end\n  private def wrapped; end\nend\ndef top; end\n"),
    ("lib/helper.rb", "module Helper\nend\n"),
    ("lib/mylib.rb", "class MyLib\nend\n"),
    ("php/src/index.php", "<?php\nnamespace App\\Models;\nrequire 'a.php';\nrequire_once __DIR__ . '/lib/b.php';\ninclude \"missing.php\";\ninclude_once(__DIR__ . \"/lib/c.php\");\nrequire $dynamic . '.php';\nuse Foo\\Bar;\nfunction topfn() {}\ninterface Shape { public function area(); }\ntrait Loud { public function shout() {} }\nclass User implements Shape {\n    public function area() {}\n    private function hidden() {}\n    protected function prot() {}\n    function noMod() {}\n}\n"),
    ("php/src/a.php", "<?php\nfunction a() {}\n"),
    ("php/src/lib/b.php", "<?php\nfunction b() {}\n"),
    ("php/src/lib/c.php", "<?php\nfunction c() {}\n"),
    ("scripts/main.sh", "#!/bin/bash\nsource ./lib.sh\n. \"common/util.sh\"\n. missing.sh\nsource \"$DIR/dyn.sh\"\ngreet() { echo hi; }\nfunction other { echo; }\n"),
    ("scripts/lib.sh", "lib_fn() { :; }\n"),
    ("common/util.sh", "util_fn() { :; }\n"),
    ("kotlin/src/main/kotlin/com/example/app/Main.kt", "package com.example.app\n\nimport com.example.util.Helper\nimport com.example.util.*\nimport com.example.util.Dup\nimport kotlin.collections.List as L\n\ninterface Greeter {\n    fun greet(): String\n}\n\nclass Service(val x: Int) : Greeter {\n    override fun greet() = \"hi\"\n    private fun secret() {}\n    internal fun inner() {}\n\n    companion object {\n        fun create() = Service(1)\n    }\n}\n\nobject Registry {\n    fun all() {}\n}\n\nenum class Color { RED }\nprivate class Hidden\nfun topLevel() {}\nprivate fun privTop() {}\n"),
    ("kotlin/src/main/kotlin/com/example/util/Helper.kt", "package com.example.util\n\nclass Helper\n"),
    ("kotlin/src/main/kotlin/com/example/util/Dup.kt", "package com.example.util\n\nclass Dup\n"),
    ("kotlin/other/com/example/util/Dup.kt", "package com.example.util\n\nclass Dup\n"),
    ("swift/Sources/App/Service.swift", "import Foundation\nimport struct Mod.Thing\n\npublic protocol Greeter {\n    func greet() -> String\n}\n\npublic class Service: Greeter {\n    public init() {}\n    public func greet() -> String { \"hi\" }\n    func internalOne() {}\n    private func secret() {}\n    open func opened() {}\n}\n\nstruct Point {\n    var x: Int\n    func norm() -> Int { x }\n}\n\nenum Color { case red }\nextension Point { func extra() {} }\npublic extension Service { func more() {} }\nfunc topLevel() {}\npublic func pub() {}\n"),
];

#[test]
fn c_cpp_ruby_php_bash_kotlin_and_swift_extract_symbols_and_resolve_imports() {
    let dir = repo(
        Some("https://example.invalid/langs-b-fixture.git"),
        text_files(LANGS_B),
    );
    let result = run(dir.path());
    assert!(
        result.summary.parse_errors.is_empty(),
        "{:?}",
        result.summary.parse_errors
    );
    let lines: Vec<String> = symbols(&result)
        .into_iter()
        .map(|(k, (kind, e))| format!("{k} {kind} {}", if e { "exported" } else { "internal" }))
        .collect();
    let under = |folder: &str| -> Vec<String> {
        let prefix = format!("{folder}/");
        lines
            .iter()
            .filter_map(|s| s.strip_prefix(&prefix).map(str::to_string))
            .collect()
    };
    let with_ext = |exts: &[&str]| -> Vec<String> {
        lines
            .iter()
            .filter(|s| {
                let path = s.split('#').next().unwrap();
                !path.contains(' ') && exts.iter().any(|e| path.ends_with(e))
            })
            .cloned()
            .collect()
    };
    assert_eq!(
        with_ext(&[".c", ".h"]),
        sorted(&[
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
        ])
    );
    assert_eq!(
        under("cpp"),
        sorted(&[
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
        ])
    );
    assert_eq!(
        with_ext(&[".rb"]),
        sorted(&[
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
        ])
    );
    assert_eq!(
        under("php"),
        sorted(&[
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
        ])
    );
    assert_eq!(
        with_ext(&[".sh"]),
        sorted(&[
            "common/util.sh#util_fn function_definition exported",
            "scripts/lib.sh#lib_fn function_definition exported",
            "scripts/main.sh#greet function_definition exported",
            "scripts/main.sh#other function_definition exported",
        ])
    );
    let kt = "src/main/kotlin/com/example/app/Main.kt";
    let kotlin: Vec<String> = under("kotlin")
        .into_iter()
        .filter(|s| s.starts_with(kt))
        .collect();
    let expected_kotlin: Vec<String> = [
        "Color enum exported",
        "Greeter interface exported",
        "Greeter.greet method exported",
        "Hidden class internal",
        "Registry object exported",
        "Registry.all method exported",
        "Service class exported",
        "Service.create method exported",
        "Service.greet method exported",
        "Service.inner method internal",
        "Service.secret method internal",
        "privTop function internal",
        "topLevel function exported",
    ]
    .iter()
    .map(|s| format!("{kt}#{s}"))
    .collect();
    let mut expected_kotlin = expected_kotlin;
    expected_kotlin.sort();
    assert_eq!(kotlin, expected_kotlin);
    assert_eq!(
        under("swift"),
        sorted(&[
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
        ])
    );
    assert_eq!(
        imports(&result),
        sorted(&[
            // C: next to the file, repository root, include/; <stdio.h> and a missing header add nothing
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
        ])
    );
}

// ---- Luau and Lua through Rojo (code-context-lua.test.ts) --------------------------------------

#[test]
fn luau_and_lua_extract_symbols_and_resolve_requires_through_rojo() {
    let project = json!({
        "name": "game",
        "tree": {
            "$className": "DataModel",
            "ReplicatedStorage": { "Shared": { "$path": "src/shared" } },
            "ServerScriptService": { "Server": { "$path": "src/server" } },
            "StarterPlayer": {
                "StarterPlayerScripts": { "Client": { "$path": "src/client" } },
            },
        },
    })
    .to_string();
    let files: &[(&str, &str)] = &[
        ("default.project.json", &project),
        ("src/shared/Greeting.luau", "--!strict\nexport type Greeting = { text: string }\ntype Private = number\nlocal Greeting = {}\nlocal function clean(name: string): string\n\treturn name\nend\nfunction Greeting.forPlayer(name: string): string\n\treturn \"Hello, \" .. clean(name)\nend\nfunction Greeting:method() end\nGreeting.arrow = function() end\nlocal helper = function() end\nreturn Greeting\n"),
        ("src/shared/Util.luau", "local Util = {}\nfunction Util.id(x) return x end\nreturn Util\n"),
        ("src/server/init.server.luau", "local ReplicatedStorage = game:GetService(\"ReplicatedStorage\")\nlocal Greeting = require(ReplicatedStorage.Shared.Greeting)\nlocal Util = require(script.Helper)\nprint(Greeting.forPlayer(\"server\"))\n"),
        ("src/server/Helper.luau", "local Util = require(game.ReplicatedStorage.Shared:WaitForChild(\"Util\"))\nlocal Self = require(script.Parent.Other)\nlocal Missing = require(game:GetService(\"ReplicatedStorage\").Missing.Thing)\nlocal Dynamic = require(someFunction())\nlocal Weird = require(workspace.Foo)\nreturn {}\n"),
        ("src/server/Other.luau", "return {}\n"),
        ("src/client/init.client.luau", "local ReplicatedStorage = game:GetService(\"ReplicatedStorage\")\nlocal Shared = ReplicatedStorage:WaitForChild(\"Shared\")\nlocal Greeting = require(Shared:FindFirstChild(\"Greeting\"))\nlocal Neighbour = require(\"./Local\")\nlocal Up = require(\"../shared/Util\")\nreturn nil\n"),
        ("src/client/Local.luau", "return {}\n"),
        ("tools/script.lua", "local util = require(\"lib.util\")\nlocal nothing = require(\"lib.nothing\")\nlocal M = {}\nfunction M.run() return util end\nlocal function private() end\nreturn M\n"),
        ("lib/util.lua", "local U = {}\nfunction U.f() end\nreturn U\n"),
    ];
    let dir = repo(
        Some("https://example.invalid/lua-fixture.git"),
        text_files(files),
    );
    let result = run(dir.path());
    assert!(
        result.summary.parse_errors.is_empty(),
        "{:?}",
        result.summary.parse_errors
    );
    expect_subset(
        &symbols(&result),
        &[
            (
                "src/shared/Greeting.luau#Greeting.forPlayer",
                "function",
                true,
            ),
            ("src/shared/Greeting.luau#Greeting:method", "function", true),
            ("src/shared/Greeting.luau#Greeting.arrow", "function", true),
            ("src/shared/Greeting.luau#clean", "function", false),
            ("src/shared/Greeting.luau#helper", "function", false),
            ("src/shared/Greeting.luau#Greeting", "type", true),
            ("src/shared/Greeting.luau#Private", "type", false),
            ("tools/script.lua#M.run", "function", true),
            ("tools/script.lua#private", "function", false),
        ],
    );
    let found = imports(&result);
    assert_eq!(
        found,
        sorted(&[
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
        ])
    );
    // Unresolvable requires (unknown instance, call result, unmapped service, missing module) add no edge.
    assert_eq!(
        found
            .iter()
            .filter(|i| i.starts_with("src/server/Helper.luau"))
            .count(),
        2
    );
    assert_eq!(
        found
            .iter()
            .filter(|i| i.starts_with("tools/script.lua"))
            .count(),
        1
    );
}

#[test]
fn rojo_project_order_and_backslash_paths() {
    // default.project.json is read first; a later project cannot remap an instance it claimed.
    let default = json!({"tree": {"Shared": {"$path": "src\\a"}}}).to_string();
    let other = json!({"tree": {"Shared": {"$path": "src/b"}}}).to_string();
    let files: &[(&str, &str)] = &[
        ("alt.project.json", &other),
        ("default.project.json", &default),
        ("src/a/Mod.luau", "return {}\n"),
        ("src/b/Mod.luau", "return {}\n"),
        (
            "main.server.luau",
            "local M = require(game.Shared.Mod)\nreturn nil\n",
        ),
        ("bad.project.json", "{not json"),
    ];
    let dir = repo(None, text_files(files));
    let result = run(dir.path());
    assert_eq!(imports(&result), ["main.server.luau -> src/a/Mod.luau"]);
}

// ---- Python (code-context-python.test.ts) ------------------------------------------------------

#[test]
fn python_adapter_extracts_symbols_and_in_repo_imports_only() {
    let a = "import os\nimport pkg.sub.b\n\n\ndef top(x):\n    return x\n\n\nasync def fetch():\n    return 1\n\n\n@staticmethod\ndef decorated():\n    return 2\n\n\ndef _helper():\n    return 3\n\n\nclass Thing:\n    def __init__(self):\n        self.v = 1\n\n    async def load(self):\n        return self.v\n\n    @property\n    def size(self):\n        return 4\n\n    def _private(self):\n        return 5\n\n\n@dataclass\nclass Boxed:\n    pass\n";
    let files: &[(&str, &str)] = &[
        ("pkg/__init__.py", ""),
        ("pkg/a.py", a),
        ("pkg/sub/__init__.py", ""),
        ("pkg/sub/b.py", "from . import c\nfrom .d import thing\nfrom .. import a\nfrom ..a import top\nfrom ..missing import nope\nfrom pkg import sub\nimport requests\nfrom collections import OrderedDict\n"),
        ("pkg/sub/c.py", "x = 1\n"),
        ("pkg/sub/d.py", "thing = 1\n"),
        ("main.py", "import pkg.a\nfrom pkg.sub import b, c\nfrom pkg import top_level\nimport json\nfrom src_pkg.core import run\nimport src_pkg.core as core\nimport numpy\n"),
        ("src/src_pkg/__init__.py", ""),
        ("src/src_pkg/core.py", "def run():\n    pass\n"),
    ];
    let dir = repo(
        Some("https://example.invalid/python-fixture.git"),
        text_files(files),
    );
    let result = run(dir.path());
    let in_a: BTreeMap<String, (String, bool)> = symbols(&result)
        .into_iter()
        .filter_map(|(k, v)| k.strip_prefix("pkg/a.py#").map(|s| (s.to_string(), v)))
        .collect();
    expect_exact(
        &in_a,
        &[
            ("top", "function_definition", true),
            ("fetch", "function_definition", true),
            ("decorated", "function_definition", true),
            ("_helper", "function_definition", false),
            ("Thing", "class_definition", true),
            ("Thing.__init__", "function_definition", true),
            ("Thing.load", "function_definition", true),
            ("Thing.size", "function_definition", true),
            ("Thing._private", "function_definition", false),
            ("Boxed", "class_definition", true),
        ],
    );
    let decorated = result
        .snapshot
        .nodes
        .iter()
        .find(|n| n.client_key.ends_with("pkg/a.py#decorated"))
        .unwrap();
    assert!(decorated.body.starts_with("@staticmethod\ndef decorated"));
    assert_eq!(
        dedup(imports(&result)),
        sorted(&[
            "pkg/a.py -> pkg/sub/b.py",
            "pkg/sub/b.py -> pkg/a.py",
            "pkg/sub/b.py -> pkg/sub/__init__.py",
            "pkg/sub/b.py -> pkg/sub/c.py",
            "pkg/sub/b.py -> pkg/sub/d.py",
            "main.py -> pkg/a.py",
            "main.py -> pkg/sub/b.py",
            "main.py -> pkg/__init__.py",
            "main.py -> src/src_pkg/core.py",
        ])
    );
}
