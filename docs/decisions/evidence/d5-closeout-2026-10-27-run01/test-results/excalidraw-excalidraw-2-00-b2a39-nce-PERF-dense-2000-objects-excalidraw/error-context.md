# Instructions

- Following Playwright test failed.
- Explain why, be concise, respect Playwright best practices.
- Provide a snippet of code with the fix, if possible.

# Test info

- Name: excalidraw.spec.ts >> excalidraw: 2,000-object performance >> PERF_dense_2000_objects
- Location: tests\browser\perf-cases.ts:15:7

# Error details

```
Error: page.evaluate: Execution context was destroyed, most likely because of a navigation.
```

# Page snapshot

```yaml
- generic [ref=f1e2]:
  - generic [ref=f1e4]:
    - generic:
      - generic:
        - generic:
          - button [ref=f1e7] [cursor=pointer]
          - region "Shapes":
            - generic [ref=f1e14]:
              - generic: To move canvas, hold mouse wheel or spacebar while dragging, or use the hand tool
              - heading "Shapes" [level=2] [ref=f1e15]
              - generic [ref=f1e16]:
                - generic "Keep selected tool active after drawing — Q" [ref=f1e17] [cursor=pointer]:
                  - checkbox "Keep selected tool active after drawing"
                - generic "Hand (panning tool) — H" [ref=f1e26] [cursor=pointer]:
                  - radio "Hand (panning tool) — H"
                - generic "Selection — V or 1" [ref=f1e35] [cursor=pointer]:
                  - radio "Selection" [checked]
                  - generic [ref=f1e36]: "1"
                - generic "Rectangle — R or 2" [ref=f1e43] [cursor=pointer]:
                  - radio "Rectangle"
                  - generic [ref=f1e44]: "2"
                - generic "Diamond — D or 3" [ref=f1e50] [cursor=pointer]:
                  - radio "Diamond"
                  - generic [ref=f1e51]: "3"
                - generic "Ellipse — O or 4" [ref=f1e57] [cursor=pointer]:
                  - radio "Ellipse"
                  - generic [ref=f1e58]: "4"
                - generic "Arrow — A or 5" [ref=f1e64] [cursor=pointer]:
                  - radio "Arrow"
                  - generic [ref=f1e65]: "5"
                - generic "Line — L or 6" [ref=f1e72] [cursor=pointer]:
                  - radio "Line"
                  - generic [ref=f1e73]: "6"
                - generic "Draw — P or 7" [ref=f1e76] [cursor=pointer]:
                  - radio "Draw"
                  - generic [ref=f1e77]: "7"
                - generic "Text — T or 8" [ref=f1e83] [cursor=pointer]:
                  - radio "Text"
                  - generic [ref=f1e84]: "8"
                - generic "Insert image — 9" [ref=f1e91] [cursor=pointer]:
                  - radio "Insert image"
                  - generic [ref=f1e92]: "9"
                - generic "Eraser — E or 0" [ref=f1e99] [cursor=pointer]:
                  - radio "Eraser"
                  - generic [ref=f1e100]: "0"
                - button "More tools" [ref=f1e108] [cursor=pointer]
          - generic "Library" [ref=f1e115]:
            - checkbox "Library"
      - contentinfo:
        - region [ref=f1e124]:
          - heading "Canvas actions" [level=2] [ref=f1e125]
          - generic [ref=f1e127]:
            - button "Zoom out" [ref=f1e128] [cursor=pointer]
            - button "Reset zoom" [ref=f1e132] [cursor=pointer]: 100%
            - button "Zoom in" [ref=f1e133] [cursor=pointer]
          - generic [ref=f1e137]:
            - button "Undo" [disabled] [ref=f1e140]
            - button "Redo" [disabled] [ref=f1e146]
        - button "Help" [ref=f1e151] [cursor=pointer]
    - generic [ref=f1e157]: Drawing canvas
  - toolbar "Ink controls" [ref=f1e158]:
    - button "Recognize" [ref=f1e159]
    - button "Clean up (fit rectangle)" [ref=f1e160]
    - button "Show original" [ref=f1e161]
    - button "Undo" [ref=f1e162]
    - generic [ref=f1e163]:
      - 'checkbox "Excalidraw tools (navigate mode: mouse and touch go to Excalidraw, a pen still inks)" [ref=f1e164]'
      - text: "Excalidraw tools (navigate mode: mouse and touch go to Excalidraw, a pen still inks)"
    - status [ref=f1e165]: "coalesced: supported · predicted: supported"
    - status [ref=f1e167]: All ink saved
```

# Test source

```ts
  1  | import { stats, type Scenario } from "@cboard/ink-core";
  2  | import { expect, test } from "@playwright/test";
  3  | import { mkdirSync, writeFileSync } from "node:fs";
  4  | import { cpus, platform, release, totalmem } from "node:os";
  5  | import { ready, replay } from "./ink-contract.js";
  6  | 
  7  | /**
  8  |  * Shared 2,000-object measurements (correction 10), registered from each prototype's spec so
  9  |  * Playwright discovers them under that project. Same workload, viewport (1280x800), DPR (1)
  10 |  * and camera path for every prototype; headless Chromium on this machine only.
  11 |  */
  12 | export function perfCases(framework: string): void {
  13 |   test.describe(`${framework}: 2,000-object performance`, () => {
  14 |     for (const scenario of ["offscreen", "dense"] as Scenario[]) {
  15 |       test(`PERF_${scenario}_2000_objects`, async ({ page, browser }) => {
  16 |         test.setTimeout(240_000);
  17 |         await ready(page, "/?test=1");
  18 |         const seeded = await page.evaluate((s) => window.__inkTest?.seed(s), scenario);
  19 |         expect(seeded?.total).toBe(2000);
> 20 |         const frames = await page.evaluate(() => window.__inkTest?.measureFrames());
     |                                   ^ Error: page.evaluate: Execution context was destroyed, most likely because of a navigation.
  21 | 
  22 |         const phase = async (mode: "full" | "incremental", fixture: string) => {
  23 |           const before = await page.evaluate(() => ({
  24 |             flushes: window.__ink?.flushes().length ?? 0,
  25 |             refresh: window.__ink?.refreshTimings().length ?? 0,
  26 |           }));
  27 |           await page.evaluate((m) => window.__ink?.setRefreshMode(m), mode);
  28 |           await replay(page, fixture);
  29 |           const flushes = (await page.evaluate(() => window.__ink?.flushes() ?? [])).slice(
  30 |             before.flushes,
  31 |           );
  32 |           const refresh = (await page.evaluate(() => window.__ink?.refreshTimings() ?? [])).slice(
  33 |             before.refresh,
  34 |           );
  35 |           return {
  36 |             mode,
  37 |             durable_save_ms: stats(flushes.map((f) => f.committed_at - f.captured_at)),
  38 |             // Diagnosis split of the same latency: wait for the flush timer vs the store write.
  39 |             buffer_wait_ms: stats(flushes.map((f) => f.cut_at - f.captured_at)),
  40 |             store_write_ms: stats(flushes.map((f) => f.committed_at - f.cut_at)),
  41 |             refresh_read_ms: stats(refresh.map((r) => r.read_ms)),
  42 |             refresh_render_ms: stats(refresh.map((r) => r.render_ms)),
  43 |           };
  44 |         };
  45 |         const full = await phase("full", "rectangle-pen");
  46 |         const incremental = await phase("incremental", "letter-O-pen");
  47 |         const log = await page.evaluate(() => window.__inkTest?.penLog());
  48 |         const result = {
  49 |           framework,
  50 |           scenario,
  51 |           seeded,
  52 |           viewport: page.viewportSize(),
  53 |           device_pixel_ratio: await page.evaluate(() => window.devicePixelRatio),
  54 |           browser: `chromium ${browser.version()} (headless)`,
  55 |           host: {
  56 |             platform: `${platform()} ${release()}`,
  57 |             cpu: cpus()[0]?.model ?? "unknown",
  58 |             cores: cpus().length,
  59 |             memory_gb: Math.round(totalmem() / 2 ** 30),
  60 |           },
  61 |           camera_frame_interval_ms: frames,
  62 |           refresh: [full, incremental],
  63 |           input_to_frame_proxy_ms: log?.strokes.slice(-2).map((s) => s.input_to_frame_ms) ?? [],
  64 |         };
  65 |         mkdirSync("test-results/perf", { recursive: true });
  66 |         writeFileSync(
  67 |           `test-results/perf/${framework}-${scenario}.json`,
  68 |           JSON.stringify(result, null, 2),
  69 |         );
  70 |         test.info().annotations.push({ type: "perf", description: JSON.stringify(result) });
  71 |         // The 100 ms bound (WB-02) applies to the active incremental path and is never relaxed.
  72 |         // The full-refresh phase is the slow baseline kept only for comparison: it is recorded
  73 |         // above and deliberately not gated, since it is not the implementation under test.
  74 |         expect.soft(incremental.durable_save_ms.max).toBeLessThanOrEqual(100);
  75 |       });
  76 |     }
  77 |   });
  78 | }
  79 | 
```