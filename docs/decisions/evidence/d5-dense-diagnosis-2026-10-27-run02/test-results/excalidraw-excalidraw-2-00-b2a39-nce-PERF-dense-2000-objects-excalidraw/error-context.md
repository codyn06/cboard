# Instructions

- Following Playwright test failed.
- Explain why, be concise, respect Playwright best practices.
- Provide a snippet of code with the fix, if possible.

# Test info

- Name: excalidraw.spec.ts >> excalidraw: 2,000-object performance >> PERF_dense_2000_objects
- Location: tests\browser\perf-cases.ts:44:7

# Error details

```
Error: expect(received).toBeLessThanOrEqual(expected)

Expected: <= 100
Received:    149.59999999403954
```

# Page snapshot

```yaml
- generic [ref=e2]:
  - generic [ref=e4]:
    - generic:
      - generic:
        - generic:
          - button [ref=e7] [cursor=pointer]
          - region "Shapes":
            - generic [ref=e14]:
              - generic: To move canvas, hold mouse wheel or spacebar while dragging, or use the hand tool
              - heading "Shapes" [level=2] [ref=e15]
              - generic [ref=e16]:
                - generic "Keep selected tool active after drawing — Q" [ref=e17] [cursor=pointer]:
                  - checkbox "Keep selected tool active after drawing"
                - generic "Hand (panning tool) — H" [ref=e26] [cursor=pointer]:
                  - radio "Hand (panning tool) — H"
                - generic "Selection — V or 1" [ref=e35] [cursor=pointer]:
                  - radio "Selection" [checked]
                  - generic [ref=e36]: "1"
                - generic "Rectangle — R or 2" [ref=e43] [cursor=pointer]:
                  - radio "Rectangle"
                  - generic [ref=e44]: "2"
                - generic "Diamond — D or 3" [ref=e50] [cursor=pointer]:
                  - radio "Diamond"
                  - generic [ref=e51]: "3"
                - generic "Ellipse — O or 4" [ref=e57] [cursor=pointer]:
                  - radio "Ellipse"
                  - generic [ref=e58]: "4"
                - generic "Arrow — A or 5" [ref=e64] [cursor=pointer]:
                  - radio "Arrow"
                  - generic [ref=e65]: "5"
                - generic "Line — L or 6" [ref=e72] [cursor=pointer]:
                  - radio "Line"
                  - generic [ref=e73]: "6"
                - generic "Draw — P or 7" [ref=e76] [cursor=pointer]:
                  - radio "Draw"
                  - generic [ref=e77]: "7"
                - generic "Text — T or 8" [ref=e83] [cursor=pointer]:
                  - radio "Text"
                  - generic [ref=e84]: "8"
                - generic "Insert image — 9" [ref=e91] [cursor=pointer]:
                  - radio "Insert image"
                  - generic [ref=e92]: "9"
                - generic "Eraser — E or 0" [ref=e99] [cursor=pointer]:
                  - radio "Eraser"
                  - generic [ref=e100]: "0"
                - button "More tools" [ref=e108] [cursor=pointer]
          - generic "Library" [ref=e115]:
            - checkbox "Library"
      - contentinfo:
        - region [ref=e124]:
          - heading "Canvas actions" [level=2] [ref=e125]
          - generic [ref=e127]:
            - button "Zoom out" [ref=e128] [cursor=pointer]
            - button "Reset zoom" [ref=e132] [cursor=pointer]: 97%
            - button "Zoom in" [ref=e133] [cursor=pointer]
          - generic [ref=e137]:
            - button "Undo" [disabled] [ref=e140]
            - button "Redo" [disabled] [ref=e146]
        - button "Help" [ref=e151] [cursor=pointer]
    - generic [ref=e157]: Drawing canvas
    - generic [ref=e158]: seed-frame-0000
    - generic [ref=e159]: seed-frame-0001
    - generic [ref=e160]: seed-frame-0002
    - generic [ref=e161]: seed-frame-0003
    - generic [ref=e162]: seed-frame-0004
    - generic [ref=e163]: seed-frame-0005
    - generic [ref=e164]: seed-frame-0006
    - generic [ref=e165]: seed-frame-0007
    - generic [ref=e166]: seed-frame-0008
    - generic [ref=e167]: seed-frame-0009
    - generic [ref=e168]: seed-frame-0010
    - generic [ref=e169]: seed-frame-0011
    - generic [ref=e170]: seed-frame-0012
    - generic [ref=e171]: seed-frame-0013
    - generic [ref=e172]: seed-frame-0014
    - generic [ref=e173]: seed-frame-0015
    - generic [ref=e174]: seed-frame-0016
    - generic [ref=e175]: seed-frame-0017
    - generic [ref=e176]: seed-frame-0018
    - generic [ref=e177]: seed-frame-0019
    - generic [ref=e178]: seed-frame-0020
    - generic [ref=e179]: seed-frame-0021
    - generic [ref=e180]: seed-frame-0022
    - generic [ref=e181]: seed-frame-0023
    - generic [ref=e182]: seed-frame-0024
    - generic [ref=e183]: seed-frame-0025
    - generic [ref=e184]: seed-frame-0026
    - generic [ref=e185]: seed-frame-0027
    - generic [ref=e186]: seed-frame-0028
    - generic [ref=e187]: seed-frame-0029
    - generic [ref=e188]: seed-frame-0030
    - generic [ref=e189]: seed-frame-0031
    - generic [ref=e190]: seed-frame-0032
    - generic [ref=e191]: seed-frame-0033
    - generic [ref=e192]: seed-frame-0034
    - generic [ref=e193]: seed-frame-0035
    - generic [ref=e194]: seed-frame-0036
    - generic [ref=e195]: seed-frame-0037
    - generic [ref=e196]: seed-frame-0038
    - generic [ref=e197]: seed-frame-0039
    - generic [ref=e198]: seed-frame-0040
    - generic [ref=e199]: seed-frame-0041
    - generic [ref=e200]: seed-frame-0042
    - generic [ref=e201]: seed-frame-0043
    - generic [ref=e202]: seed-frame-0044
    - generic [ref=e203]: seed-frame-0045
    - generic [ref=e204]: seed-frame-0046
    - generic [ref=e205]: seed-frame-0047
    - generic [ref=e206]: seed-frame-0048
    - generic [ref=e207]: seed-frame-0049
    - generic [ref=e208]: seed-frame-0050
    - generic [ref=e209]: seed-frame-0051
    - generic [ref=e210]: seed-frame-0052
    - generic [ref=e211]: seed-frame-0053
    - generic [ref=e212]: seed-frame-0054
    - generic [ref=e213]: seed-frame-0055
    - generic [ref=e214]: seed-frame-0056
    - generic [ref=e215]: seed-frame-0057
    - generic [ref=e216]: seed-frame-0058
    - generic [ref=e217]: seed-frame-0059
    - generic [ref=e218]: seed-frame-0060
    - generic [ref=e219]: seed-frame-0061
    - generic [ref=e220]: seed-frame-0062
    - generic [ref=e221]: seed-frame-0063
    - generic [ref=e222]: seed-frame-0064
    - generic [ref=e223]: seed-frame-0065
    - generic [ref=e224]: seed-frame-0066
    - generic [ref=e225]: seed-frame-0067
    - generic [ref=e226]: seed-frame-0068
    - generic [ref=e227]: seed-frame-0069
    - generic [ref=e228]: seed-frame-0070
    - generic [ref=e229]: seed-frame-0071
    - generic [ref=e230]: seed-frame-0072
    - generic [ref=e231]: seed-frame-0073
    - generic [ref=e232]: seed-frame-0074
    - generic [ref=e233]: seed-frame-0075
    - generic [ref=e234]: seed-frame-0076
    - generic [ref=e235]: seed-frame-0077
    - generic [ref=e236]: seed-frame-0078
    - generic [ref=e237]: seed-frame-0079
    - generic [ref=e238]: seed-frame-0080
    - generic [ref=e239]: seed-frame-0081
    - generic [ref=e240]: seed-frame-0082
    - generic [ref=e241]: seed-frame-0083
    - generic [ref=e242]: seed-frame-0084
    - generic [ref=e243]: seed-frame-0085
    - generic [ref=e244]: seed-frame-0086
    - generic [ref=e245]: seed-frame-0087
    - generic [ref=e246]: seed-frame-0088
    - generic [ref=e247]: seed-frame-0089
    - generic [ref=e248]: seed-frame-0090
    - generic [ref=e249]: seed-frame-0091
    - generic [ref=e250]: seed-frame-0092
    - generic [ref=e251]: seed-frame-0093
    - generic [ref=e252]: seed-frame-0094
    - generic [ref=e253]: seed-frame-0095
    - generic [ref=e254]: seed-frame-0096
    - generic [ref=e255]: seed-frame-0097
    - generic [ref=e256]: seed-frame-0098
    - generic [ref=e257]: seed-frame-0099
    - generic [ref=e258]: seed-frame-0100
    - generic [ref=e259]: seed-frame-0101
    - generic [ref=e260]: seed-frame-0102
    - generic [ref=e261]: seed-frame-0103
    - generic [ref=e262]: seed-frame-0104
    - generic [ref=e263]: seed-frame-0105
    - generic [ref=e264]: seed-frame-0106
    - generic [ref=e265]: seed-frame-0107
    - generic [ref=e266]: seed-frame-0108
    - generic [ref=e267]: seed-frame-0109
    - generic [ref=e268]: seed-frame-0110
    - generic [ref=e269]: seed-frame-0111
    - generic [ref=e270]: seed-frame-0112
    - generic [ref=e271]: seed-frame-0113
    - generic [ref=e272]: seed-frame-0114
    - generic [ref=e273]: seed-frame-0115
    - generic [ref=e274]: seed-frame-0116
    - generic [ref=e275]: seed-frame-0117
    - generic [ref=e276]: seed-frame-0118
    - generic [ref=e277]: seed-frame-0119
    - generic [ref=e278]: seed-frame-0120
    - generic [ref=e279]: seed-frame-0121
    - generic [ref=e280]: seed-frame-0122
    - generic [ref=e281]: seed-frame-0123
    - generic [ref=e282]: seed-frame-0124
    - generic [ref=e283]: seed-frame-0125
    - generic [ref=e284]: seed-frame-0126
    - generic [ref=e285]: seed-frame-0127
    - generic [ref=e286]: seed-frame-0128
    - generic [ref=e287]: seed-frame-0129
    - generic [ref=e288]: seed-frame-0130
    - generic [ref=e289]: seed-frame-0131
    - generic [ref=e290]: seed-frame-0132
    - generic [ref=e291]: seed-frame-0133
    - generic [ref=e292]: seed-frame-0134
    - generic [ref=e293]: seed-frame-0135
    - generic [ref=e294]: seed-frame-0136
    - generic [ref=e295]: seed-frame-0137
    - generic [ref=e296]: seed-frame-0138
    - generic [ref=e297]: seed-frame-0139
    - generic [ref=e298]: seed-frame-0140
    - generic [ref=e299]: seed-frame-0141
    - generic [ref=e300]: seed-frame-0142
    - generic [ref=e301]: seed-frame-0143
    - generic [ref=e302]: seed-frame-0144
    - generic [ref=e303]: seed-frame-0145
    - generic [ref=e304]: seed-frame-0146
    - generic [ref=e305]: seed-frame-0147
    - generic [ref=e306]: seed-frame-0148
    - generic [ref=e307]: seed-frame-0149
    - generic [ref=e308]: seed-frame-0150
    - generic [ref=e309]: seed-frame-0151
    - generic [ref=e310]: seed-frame-0152
    - generic [ref=e311]: seed-frame-0153
    - generic [ref=e312]: seed-frame-0154
    - generic [ref=e313]: seed-frame-0155
    - generic [ref=e314]: seed-frame-0156
    - generic [ref=e315]: seed-frame-0157
    - generic [ref=e316]: seed-frame-0158
    - generic [ref=e317]: seed-frame-0159
    - generic [ref=e318]: seed-frame-0160
    - generic [ref=e319]: seed-frame-0161
    - generic [ref=e320]: seed-frame-0162
    - generic [ref=e321]: seed-frame-0163
    - generic [ref=e322]: seed-frame-0164
    - generic [ref=e323]: seed-frame-0165
    - generic [ref=e324]: seed-frame-0166
    - generic [ref=e325]: seed-frame-0167
    - generic [ref=e326]: seed-frame-0168
    - generic [ref=e327]: seed-frame-0169
    - generic [ref=e328]: seed-frame-0170
    - generic [ref=e329]: seed-frame-0171
    - generic [ref=e330]: seed-frame-0172
    - generic [ref=e331]: seed-frame-0173
    - generic [ref=e332]: seed-frame-0174
    - generic [ref=e333]: seed-frame-0175
    - generic [ref=e334]: seed-frame-0176
    - generic [ref=e335]: seed-frame-0177
    - generic [ref=e336]: seed-frame-0178
    - generic [ref=e337]: seed-frame-0179
    - generic [ref=e338]: seed-frame-0180
    - generic [ref=e339]: seed-frame-0181
    - generic [ref=e340]: seed-frame-0182
    - generic [ref=e341]: seed-frame-0183
    - generic [ref=e342]: seed-frame-0184
    - generic [ref=e343]: seed-frame-0185
    - generic [ref=e344]: seed-frame-0186
    - generic [ref=e345]: seed-frame-0187
    - generic [ref=e346]: seed-frame-0188
    - generic [ref=e347]: seed-frame-0189
    - generic [ref=e348]: seed-frame-0190
    - generic [ref=e349]: seed-frame-0191
    - generic [ref=e350]: seed-frame-0192
    - generic [ref=e351]: seed-frame-0193
    - generic [ref=e352]: seed-frame-0194
    - generic [ref=e353]: seed-frame-0195
    - generic [ref=e354]: seed-frame-0196
    - generic [ref=e355]: seed-frame-0197
    - generic [ref=e356]: seed-frame-0198
    - generic [ref=e357]: seed-frame-0199
  - toolbar "Ink controls" [ref=e358]:
    - button "Recognize" [ref=e359]
    - button "Clean up (fit rectangle)" [ref=e360]
    - button "Show original" [ref=e361]
    - button "Undo" [ref=e362]
    - generic [ref=e363]:
      - 'checkbox "Excalidraw tools (navigate mode: mouse and touch go to Excalidraw, a pen still inks)" [ref=e364]'
      - text: "Excalidraw tools (navigate mode: mouse and touch go to Excalidraw, a pen still inks)"
    - status [ref=e365]: "coalesced: supported · predicted: supported"
    - status [ref=e367]: All ink saved
```

# Test source

```ts
  3   | import { mkdirSync, writeFileSync } from "node:fs";
  4   | import { cpus, platform, release, totalmem } from "node:os";
  5   | import { ready, replay } from "./ink-contract.js";
  6   | 
  7   | /**
  8   |  * Shared 2,000-object measurements (correction 10), registered from each prototype's spec so
  9   |  * Playwright discovers them under that project. Same workload, viewport (1280x800), DPR (1)
  10  |  * and camera path for every prototype; headless Chromium on this machine only.
  11  |  */
  12  | export function perfCases(framework: string): void {
  13  |   test.describe(`${framework}: 2,000-object performance`, () => {
  14  |     let lifecycle: { at: string; kind: string; detail: string }[] = [];
  15  |     test.beforeEach(({ page }) => {
  16  |       lifecycle = [];
  17  |       const record = (kind: string, detail: string) => {
  18  |         lifecycle.push({ at: new Date().toISOString(), kind, detail });
  19  |       };
  20  |       page.on("framenavigated", (frame) => {
  21  |         if (frame === page.mainFrame()) record("navigation", frame.url());
  22  |       });
  23  |       page.on("console", (message) => {
  24  |         if (message.type() === "error" || message.text().includes("[vite]")) {
  25  |           record(`console.${message.type()}`, message.text());
  26  |         }
  27  |       });
  28  |       page.on("pageerror", (error) => {
  29  |         record("pageerror", error.message);
  30  |       });
  31  |       page.on("crash", () => {
  32  |         record("crash", "page crashed");
  33  |       });
  34  |     });
  35  |     test.afterEach(async ({ page }, testInfo) => {
  36  |       if (testInfo.status !== testInfo.expectedStatus) {
  37  |         await testInfo.attach("browser-lifecycle", {
  38  |           body: JSON.stringify({ url: page.url(), lifecycle }, null, 2),
  39  |           contentType: "application/json",
  40  |         });
  41  |       }
  42  |     });
  43  |     for (const scenario of ["offscreen", "dense"] as Scenario[]) {
  44  |       test(`PERF_${scenario}_2000_objects`, async ({ page, browser }) => {
  45  |         test.setTimeout(240_000);
  46  |         await ready(page, "/?test=1");
  47  |         const seeded = await page.evaluate((s) => window.__inkTest?.seed(s), scenario);
  48  |         expect(seeded?.total).toBe(2000);
  49  |         const frames = await page.evaluate(() => window.__inkTest?.measureFrames());
  50  | 
  51  |         const phase = async (mode: "full" | "incremental", fixture: string) => {
  52  |           const before = await page.evaluate(() => ({
  53  |             flushes: window.__ink?.flushes().length ?? 0,
  54  |             refresh: window.__ink?.refreshTimings().length ?? 0,
  55  |           }));
  56  |           await page.evaluate((m) => window.__ink?.setRefreshMode(m), mode);
  57  |           await replay(page, fixture);
  58  |           const flushes = (await page.evaluate(() => window.__ink?.flushes() ?? [])).slice(
  59  |             before.flushes,
  60  |           );
  61  |           const refresh = (await page.evaluate(() => window.__ink?.refreshTimings() ?? [])).slice(
  62  |             before.refresh,
  63  |           );
  64  |           return {
  65  |             mode,
  66  |             durable_save_ms: stats(flushes.map((f) => f.committed_at - f.captured_at)),
  67  |             // Diagnosis split of the same latency: wait for the flush timer vs the store write.
  68  |             buffer_wait_ms: stats(flushes.map((f) => f.cut_at - f.captured_at)),
  69  |             store_write_ms: stats(flushes.map((f) => f.committed_at - f.cut_at)),
  70  |             refresh_read_ms: stats(refresh.map((r) => r.read_ms)),
  71  |             refresh_render_ms: stats(refresh.map((r) => r.render_ms)),
  72  |           };
  73  |         };
  74  |         const full = await phase("full", "rectangle-pen");
  75  |         const incremental = await phase("incremental", "letter-O-pen");
  76  |         const log = await page.evaluate(() => window.__inkTest?.penLog());
  77  |         const result = {
  78  |           framework,
  79  |           scenario,
  80  |           seeded,
  81  |           viewport: page.viewportSize(),
  82  |           device_pixel_ratio: await page.evaluate(() => window.devicePixelRatio),
  83  |           browser: `chromium ${browser.version()} (headless)`,
  84  |           host: {
  85  |             platform: `${platform()} ${release()}`,
  86  |             cpu: cpus()[0]?.model ?? "unknown",
  87  |             cores: cpus().length,
  88  |             memory_gb: Math.round(totalmem() / 2 ** 30),
  89  |           },
  90  |           camera_frame_interval_ms: frames,
  91  |           refresh: [full, incremental],
  92  |           input_to_frame_proxy_ms: log?.strokes.slice(-2).map((s) => s.input_to_frame_ms) ?? [],
  93  |         };
  94  |         mkdirSync("test-results/perf", { recursive: true });
  95  |         writeFileSync(
  96  |           `test-results/perf/${framework}-${scenario}.json`,
  97  |           JSON.stringify(result, null, 2),
  98  |         );
  99  |         test.info().annotations.push({ type: "perf", description: JSON.stringify(result) });
  100 |         // The 100 ms bound (WB-02) applies to the active incremental path and is never relaxed.
  101 |         // The full-refresh phase is the slow baseline kept only for comparison: it is recorded
  102 |         // above and deliberately not gated, since it is not the implementation under test.
> 103 |         expect.soft(incremental.durable_save_ms.max).toBeLessThanOrEqual(100);
      |                                                      ^ Error: expect(received).toBeLessThanOrEqual(expected)
  104 |       });
  105 |     }
  106 |   });
  107 | }
  108 | 
```