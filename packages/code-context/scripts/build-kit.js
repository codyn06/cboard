/* global console */
// Copies the connect kit into packages/code-context/kit/ so the published package can run
// `cboard connect` without a cboard checkout. scripts/ stays the single source of truth; kit/ is
// generated (gitignored) and keeps the same layout (kit/cboard-connect.js, kit/cboard-kit/**), so
// cboard-connect finds its kit relative to its own module URL in both places.
import { cpSync, mkdirSync, rmSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const packageRoot = join(dirname(fileURLToPath(import.meta.url)), "..");
const scripts = join(packageRoot, "..", "..", "scripts");
const kit = join(packageRoot, "kit");

rmSync(kit, { recursive: true, force: true });
mkdirSync(kit, { recursive: true });
cpSync(join(scripts, "cboard-connect.js"), join(kit, "cboard-connect.js"));
cpSync(join(scripts, "cboard-kit"), join(kit, "cboard-kit"), {
  recursive: true,
  // Type declarations are for this repo's own tests, not for the installed package.
  filter: (source) => !source.endsWith(".d.ts"),
});
console.log("kit copied to packages/code-context/kit");
