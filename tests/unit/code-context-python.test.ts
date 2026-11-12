import { describe, it, expect } from "vitest";
import { mkdtempSync, mkdirSync, writeFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { execFileSync } from "node:child_process";
import { extract } from "../../packages/code-context/src/extract.js";
import { loadGrammar } from "../../packages/code-context/src/adapters/grammar.js";

const files: Record<string, string> = {
  "pkg/__init__.py": "",
  "pkg/a.py": `import os
import pkg.sub.b


def top(x):
    return x


async def fetch():
    return 1


@staticmethod
def decorated():
    return 2


def _helper():
    return 3


class Thing:
    def __init__(self):
        self.v = 1

    async def load(self):
        return self.v

    @property
    def size(self):
        return 4

    def _private(self):
        return 5


@dataclass
class Boxed:
    pass
`,
  "pkg/sub/__init__.py": "",
  "pkg/sub/b.py": `from . import c
from .d import thing
from .. import a
from ..a import top
from ..missing import nope
from pkg import sub
import requests
from collections import OrderedDict
`,
  "pkg/sub/c.py": "x = 1\n",
  "pkg/sub/d.py": "thing = 1\n",
  "main.py": `import pkg.a
from pkg.sub import b, c
from pkg import top_level
import json
from src_pkg.core import run
import src_pkg.core as core
import numpy
`,
  "src/src_pkg/__init__.py": "",
  "src/src_pkg/core.py": "def run():\n    pass\n",
};

const fixtureRepo = () => {
  const root = mkdtempSync(join(tmpdir(), "cboard-python-fixture-"));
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
  git("remote", "add", "origin", "https://example.invalid/python-fixture.git");
  for (const [path, content] of Object.entries(files)) {
    mkdirSync(dirname(join(root, path)), { recursive: true });
    writeFileSync(join(root, path), content);
  }
  git("add", "-A");
  git("commit", "-m", "fixture");
  return root;
};

describe("Python adapter", () => {
  it("loads the builtin python grammar", async () => {
    expect(await loadGrammar({ builtin: "python" })).toBeDefined();
  });

  it("extracts symbols and in-repo imports only", async () => {
    const root = fixtureRepo();
    try {
      const result = await extract(root);
      const pathOf = (key: string) => key.slice(key.indexOf(":", key.indexOf(":") + 1) + 1);
      const symbols = result.nodes
        .filter((n) => n.type === "symbol" && pathOf(n.clientKey).startsWith("pkg/a.py#"))
        .map((n) => [
          n.properties.name ?? pathOf(n.clientKey),
          n.properties.kind,
          n.properties.exported,
        ]);
      expect(
        Object.fromEntries(
          symbols.map(([n, k, e]) => [pathOf(String(n)).replace("pkg/a.py#", ""), [k, e]]),
        ),
      ).toEqual({
        top: ["function_definition", true],
        fetch: ["function_definition", true],
        decorated: ["function_definition", true],
        _helper: ["function_definition", false],
        Thing: ["class_definition", true],
        "Thing.__init__": ["function_definition", true],
        "Thing.load": ["function_definition", true],
        "Thing.size": ["function_definition", true],
        "Thing._private": ["function_definition", false],
        Boxed: ["class_definition", true],
      });
      const decorated = result.nodes.find((n) => n.clientKey.endsWith("pkg/a.py#decorated"));
      expect(decorated?.body).toMatch(/^@staticmethod\ndef decorated/);

      const imports = new Set(
        result.edges
          .filter((e) => e.type === "imports")
          .map((e) => `${pathOf(e.from)} -> ${pathOf(e.to)}`)
          .sort(),
      );
      expect([...imports]).toEqual(
        [
          "pkg/a.py -> pkg/sub/b.py",
          "pkg/sub/b.py -> pkg/a.py",
          "pkg/sub/b.py -> pkg/sub/__init__.py",
          "pkg/sub/b.py -> pkg/sub/c.py",
          "pkg/sub/b.py -> pkg/sub/d.py",
          "main.py -> pkg/a.py",
          "main.py -> pkg/sub/b.py",
          "main.py -> pkg/__init__.py",
          "main.py -> src/src_pkg/core.py",
        ].sort(),
      );
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });
});
