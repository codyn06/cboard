# Slice D: Excalidraw license source and dependency advisories (read-only, 2026-10-26)

## License

- Installed: `@excalidraw/excalidraw@0.18.1` (`npm ls`: `cboard -> @cboard/proto-excalidraw@0.0.0 -> @excalidraw/excalidraw@0.18.1`, hoisted at `node_modules/@excalidraw/excalidraw`).
- Published package.json: `"license": "MIT"`, `"repository": "https://github.com/excalidraw/excalidraw"`, **no `gitHead` field**.
- Published package contents: `dist/`, `node_modules/`, `package.json`, `README.md`. **There is no LICENSE file in the published package.**
- Matching tag: `v0.18.1` exists (`git ls-remote --tags`: `a2ec2889babf7d2295469c6d90ebe77fae57df84 refs/tags/v0.18.1`, a lightweight tag). `packages/excalidraw/package.json` at that tag reads `"name": "@excalidraw/excalidraw"`, `"version": "0.18.1"`, `"license": "MIT"`.
- Source URL (HTTP 200): https://raw.githubusercontent.com/excalidraw/excalidraw/v0.18.1/LICENSE
  - sha256 `1352d204fdb90d5e482c13139d848bc2c9300a9a7de358a0a558a23e72d0d8be`. Byte-identical to the `v0.18.0` copy.
- The file says, verbatim:

```
MIT License

Copyright (c) 2020 Excalidraw

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

### Questions for the user to verify (no interpretation given)
1. The npm tarball has no LICENSE file and no `gitHead`. Do you accept the `v0.18.1` tag file as the license of the published artifact? Provenance from tag to tarball is not proven; only the version string at the tag matches.
2. The dist bundles third-party code with its own banners, for example `dist/prod/chunk-EIO257PC.js` has `@license ... fonteditor-core ... Copyright (c) 2014 ecomfe` and `@license MIT Copyright (c) 2019 Ebrahim Byagowi`. Does that bundled code need its own review?
3. `prototypes/excalidraw/vite.config.ts` sets `publicDir` to Excalidraw's `dist/prod`, so a build ships its font files. What licenses do those fonts carry? I did not check.
4. The ~30 runtime dependencies (mermaid, katex, roughjs, pica, radix, jotai, and others) plus their transitive dependencies are unreviewed. Do you want a full transitive license inventory?

## Advisory summary

`npm audit --json` (repo root, after tldraw removal): metadata `{"low":2,"moderate":7,"high":2,"critical":0,"total":11}`.

- **Affected package entries: 11** (npm's per-package count). 3 packages carry advisories directly: `nanoid`, `lodash-es`, `katex`. The other 8 entries are inherited through `via`: `@excalidraw/excalidraw`, `@excalidraw/mermaid-to-excalidraw`, `@mermaid-js/parser`, `langium`, `chevrotain`, `@chevrotain/gast`, `@chevrotain/cst-dts-gen`, `mermaid`.
- **Unique advisories: 8 by GHSA id** (12 npm source ids; npm splits some GHSAs into separate 3.x and 4.x/5.x records):
  - nanoid: 4 GHSAs (3 high, 1 moderate)
  - lodash-es: 3 GHSAs (1 high, 2 moderate)
  - katex: 1 GHSA (low)
- Every entry comes through `@excalidraw/excalidraw@0.18.1`. **No advisory comes from dev tooling or any non-Excalidraw path** (section 4).

| GHSA | package | severity | vulnerable range / installed | path(s) | vulnerable API | our/Excalidraw usage | reachability | fixed by newer Excalidraw? |
|---|---|---|---|---|---|---|---|---|
| GHSA-mwcw-c2x4-8c55 (CVE-2024-55565) | nanoid | moderate | <3.3.8; >=4.0.0 <5.0.9 / **3.3.3** and **4.0.2** | excalidraw@0.18.1 > nanoid@3.3.3; excalidraw > mermaid-to-excalidraw@2.2.2 > nanoid@4.0.2 | `nanoid(size)` (and non-secure) with a **non-integer** size | Our code: no nanoid import. Excalidraw imports only `{nanoid}` from `"nanoid"` (3 sites) and calls `nanoid()` twice and `nanoid(40)` once (`generateIdFromFile` fallback, dev `chunk-4FTI6OG3.js:24784`). mermaid-to-excalidraw imports only `{nanoid}` and calls only `nanoid()` | unused feature path (every call site has no size or the integer literal 40) | No: next `0.18.0-17d8904` still pins `nanoid 3.3.3` and `mermaid-to-excalidraw 2.2.2`, which pins `nanoid 4.0.2` |
| GHSA-28wg-ghj8-5hjv (CVE-2026-67214) | nanoid | high | <3.3.16; >=4.0.0 <5.1.16 / 3.3.3, 4.0.2 | same two | `nanoid`/`customAlphabet` in **`nanoid/non-secure`** with a **negative** size | No importer of `nanoid/non-secure` resolves to 3.3.3 or 4.0.2 (only `"nanoid"` main) | unused feature path | No (same pins) |
| GHSA-2v37-7h3g-55p8 (CVE-2026-67213) | nanoid | high | <3.3.18; >=4.0.0 <5.1.6 / 3.3.3, 4.0.2 | same two | `customAlphabet` / `customRandom` with size **0** | Neither consumer imports `customAlphabet` or `customRandom` | unused feature path | No (same pins) |
| GHSA-xwg4-73v4-xw9w (CVE-2026-73086) | nanoid | high | <3.3.12; >=4.0.0 <5.1.11 / 3.3.3, 4.0.2 | same two | `nanoid(size)` with **size >= 2^31** (`size \|= 0` overflow corrupts the pool; described in Node `index.js`) | Only constant sizes (default, 40). Vite resolves the browser build (`exports.browser` = `index.browser.js`) | unused feature path | No (same pins) |
| GHSA-r5fr-rjxr-66jc (CVE-2026-4800) | lodash-es | high | >=4.0.0 <=4.17.23 / **4.17.21** (single copy) | excalidraw > mermaid-to-excalidraw > @mermaid-js/parser@0.6.3 > langium@3.3.1 > {chevrotain@11.0.3 (+@chevrotain/gast, @chevrotain/cst-dts-gen), chevrotain-allstar@0.3.1} > lodash-es; excalidraw > mermaid-to-excalidraw > mermaid@11.17.2 > dagre-d3-es@7.0.14 > lodash-es | `_.template` `options.imports` key names, and inherited keys through `assignInWith` | Our code: none. lodash-es has exactly 5 importers in node_modules (chevrotain, @chevrotain/gast, @chevrotain/cst-dts-gen, chevrotain-allstar, dagre-d3-es). None imports or calls `template` (named-import lists in notes). dagre-d3-es uses `import * as _`, and its src has no `_.template` and no `_[...]` dynamic access | unused feature path | No: chevrotain 11.0.3 pins `lodash-es 4.17.21` exactly, langium 3.3.1 uses `chevrotain ~11.0.3`, and every Excalidraw version pins `mermaid-to-excalidraw 2.2.2` and `@mermaid-js/parser ^0.6.3`. (dagre-d3-es `^4.17.21` could resolve to 4.18.1 on a re-resolve, but the chevrotain pin keeps a 4.17.21 copy) |
| GHSA-f23m-r3pf-42rh (CVE-2026-2950) | lodash-es | moderate | <=4.17.23 / 4.17.21 | same | `_.unset` / `_.omit` with array-wrapped paths (prototype property deletion) | No importer uses `unset`, `omit`, or `pullAt`/`remove` (the only lodash-es modules that reach `_baseUnset` besides unset/omit) | unused feature path | No (same) |
| GHSA-xxjr-mmjv-4gpg (CVE-2025-13465) | lodash-es | moderate | >=4.0.0 <=4.17.22 / 4.17.21 | same | `_.unset` / `_.omit` crafted paths | as above | unused feature path | No (same) |
| GHSA-238p-pmpm-9mq7 (CVE-2026-103923) | katex | low | >=0.11.0 <0.18.2 / **0.16.47** | excalidraw > mermaid-to-excalidraw > mermaid@11.17.2 > katex@0.16.47 | Reads inherited `Object.prototype` props as options (for example `trust`). Needs a pre-existing prototype-pollution source plus attacker-controlled math | Our code: none. mermaid core `chunk-DU6HZSFF.mjs:5235-5245` lazy-imports katex and calls `katex.renderToString(c,{throwOnError,displayMode,output})` for `$$...$$` labels, sanitized afterwards by `sanitizeText`. mermaid-to-excalidraw calls `mermaid.render(id, definition, …)` (`parseMermaid.js:84`) on user-supplied Mermaid text | **unknown** (leaning reachable as a call; exploitability depends on a separate prototype-pollution source, and I found none) | No: mermaid `^11.12.1` already at latest 11.x (11.17.2) declares `katex ^0.16.47`, which cannot reach 0.18.2. mermaid 12.x is outside the range |

### Is the vulnerable code in the Excalidraw browser bundle?
- **nanoid@3.3.3**: yes, eagerly. `dist/{dev,prod}` keep `import {nanoid} from "nanoid"` as an external, which our Vite build resolves to the nested 3.3.3.
- **mermaid-to-excalidraw (nanoid@4.0.2, mermaid, katex, lodash-es, chevrotain, langium)**: as a **lazy chunk**. Excalidraw loads it through `import("@excalidraw/mermaid-to-excalidraw")` in two places:
  - the Text-to-Diagram/Mermaid dialog (`dist/dev/index.js:18860`, fires when that component mounts)
  - the **paste handler** when pasted text passes `isMaybeMermaidDefinition` (`index.js:25537`, then `parseMermaidToExcalidraw(data.text)`)

  Our prototype mounts `<Excalidraw excalidrawAPI={setApi} />` with default UI (no `UIOptions`), so neither entry point is disabled in config. I did not verify whether our ink-capture overlay blocks paste, and I did not build the bundle to confirm chunk output.

## Evidence notes

- **katex (unknown).** Proven: user Mermaid text reaches `mermaid.render` through the Excalidraw paste and TTD paths, and mermaid contains a `katex.renderToString` call for `$$` labels. Not proven: that `mermaid.render` reaches `renderKatexSanitized` for every diagram type mermaid-to-excalidraw renders, and whether any prototype-pollution source exists in the page (the lodash `unset`/`omit` ones are deletion-only and unused). So this stays unknown.
- **nanoid (unused feature path).** Based on reading **every** importer that resolves to the vulnerable copies:
  - only `@excalidraw/excalidraw` (4 files: dev and prod `index.js`, the dev chunk, and the prod chunk K2UTITRG) resolves to 3.3.3
  - only `@excalidraw/mermaid-to-excalidraw` (6 imports) resolves to 4.0.2
  - all call sites: prod `=Q5()`, `:Vb()`, `,A9(40)`; dev `nanoid()`, `nanoid()`, `nanoid2(40)`; m2e `nanoid()` x7

  No caller passes a variable size, and none uses `customAlphabet`, `customRandom`, or `non-secure`. A future Excalidraw change could alter this; it rests on the current call sites only.
- **lodash-es (unused feature path).** Based on reading named-import lists for all 5 importers:
  - chevrotain: assign clone compact defaults difference drop dropRight every filter find first flatMap flatten forEach groupBy has identity includes indexOf isArray isEmpty isFunction isObject isRegExp isString isUndefined keys last map noop pickBy reduce reject some uniq values
  - gast: assign every forEach includes isRegExp isString map pickBy some
  - cst-dts-gen: assign flatten groupBy isArray map reduce some uniq upperFirst values
  - chevrotain-allstar: filter flatMap flatten forEach isEmpty map min reduce uniqBy
  - dagre-d3-es `_.*` calls: forEach map isUndefined each filter values reduce range max constant sortBy keys min flatten uniqueId pick mapValues last zipObject minBy merge isFunction find now isEmpty has union transform size isPlainObject isArray forOwn forIn defaults cloneDeep clone
  - in lodash-es, `_baseUnset` is used only by `unset`, `omit`, `_basePullAt` (pullAt/remove), and the namespace aggregates; none of these is called. `template` is not called
  - grep hits for "template"/"remove" in chevrotain were comments only
- npm's `fixAvailable` for all 11 entries is `@excalidraw/excalidraw@0.17.6` (`isSemVerMajor: true`, a downgrade). I did not apply it. **0.17.6 declares no `dependencies` at all because it is a pre-bundled webpack build.** Its tarball (`dist/excalidraw.production.min.js` and vendor chunks) contains the nanoid url-alphabet string and 80 `mermaid-to-excalidraw` references, so the code is inlined where npm audit cannot see it. The audit "fix" is therefore **not evidence of a fix**; the bundled versions are unknown (this is string evidence only).
- Newer Excalidraw: `latest` = 0.18.1 (installed, published 2026-04-20). There is no newer stable release. `next` = `0.18.0-17d8904` (published 2026-10-19, a prerelease that sorts *below* 0.18.1 in semver). It still pins `nanoid 3.3.3` and `@excalidraw/mermaid-to-excalidraw 2.2.2`. A newer `mermaid-to-excalidraw 2.3.0` exists, but Excalidraw pins 2.2.2 exactly, and 2.3.0 itself still pins `nanoid 4.0.2` with `@mermaid-js/parser ^0.6.3`.

## 4. Advisories not through Excalidraw
None. `nanoid@3.3.20` (vite 8.3.5 > postcss 8.5.32, dev/build only) is outside every vulnerable range (<=3.3.17) and is not flagged. npm audit reported nothing for eslint, vitest, playwright, typescript, or prettier.

## Commands run (all read-only)
- `npm ls @excalidraw/excalidraw`; `npm ls <pkg> --all` for nanoid, lodash-es, katex, mermaid, chevrotain, langium, @mermaid-js/parser, @chevrotain/gast, @chevrotain/cst-dts-gen
- `node -e` reads of `node_modules/@excalidraw/excalidraw/package.json`, nanoid package.json `exports`, mermaid `exports`
- `npm audit --json > scratchpad/audit.json` (exit 1, as expected with vulns)
- `curl https://api.github.com/advisories/<GHSA>` for the 8 GHSAs
- `git ls-remote --tags https://github.com/excalidraw/excalidraw`; `curl https://raw.githubusercontent.com/excalidraw/excalidraw/v0.18.1/LICENSE` (and v0.18.0 for comparison, plus `/v0.18.1/packages/excalidraw/package.json`)
- `npm view @excalidraw/excalidraw dist-tags|versions|time --json`; `npm view @excalidraw/excalidraw@0.18.0-17d8904 dependencies`; `@0.17.6 dependencies` (empty); `npm view` for mermaid, dagre-d3-es, katex, nanoid, langium, chevrotain, @mermaid-js/parser, mermaid-to-excalidraw
- `npm pack @excalidraw/excalidraw@0.17.6 --pack-destination scratchpad/p0176` (extracted in scratchpad only)
- grep over `node_modules/{@excalidraw/*,lodash-es,chevrotain,@chevrotain/*,chevrotain-allstar,dagre-d3-es,mermaid}` and over `prototypes/ packages/ tests/` (excluding node_modules) for nanoid/lodash/katex/mermaid imports. Our code imports none of them.
