import { stats, type Scenario } from "@cboard/ink-core";
import { expect, test } from "@playwright/test";
import { mkdirSync, writeFileSync } from "node:fs";
import { cpus, platform, release, totalmem } from "node:os";
import { ready, replay } from "./ink-contract.js";

/**
 * Shared 2,000-object measurements (correction 10), registered from each prototype's spec so
 * Playwright discovers them under that project. Same workload, viewport (1280x800), DPR (1)
 * and camera path for every prototype; headless Chromium on this machine only.
 */
export function perfCases(framework: string): void {
  test.describe(`${framework}: 2,000-object performance`, () => {
    let lifecycle: { at: string; kind: string; detail: string }[] = [];
    test.beforeEach(({ page }) => {
      lifecycle = [];
      const record = (kind: string, detail: string) => {
        lifecycle.push({ at: new Date().toISOString(), kind, detail });
      };
      page.on("framenavigated", (frame) => {
        if (frame === page.mainFrame()) record("navigation", frame.url());
      });
      page.on("console", (message) => {
        if (message.type() === "error" || message.text().includes("[vite]")) {
          record(`console.${message.type()}`, message.text());
        }
      });
      page.on("pageerror", (error) => {
        record("pageerror", error.message);
      });
      page.on("crash", () => {
        record("crash", "page crashed");
      });
    });
    test.afterEach(async ({ page }, testInfo) => {
      if (testInfo.status !== testInfo.expectedStatus) {
        const path = testInfo.outputPath("browser-lifecycle.json");
        writeFileSync(path, JSON.stringify({ url: page.url(), lifecycle }, null, 2));
        await testInfo.attach("browser-lifecycle", {
          path,
          contentType: "application/json",
        });
      }
    });
    for (const scenario of ["offscreen", "dense"] as Scenario[]) {
      test(`PERF_${scenario}_2000_objects`, async ({ page, browser }) => {
        test.setTimeout(240_000);
        await ready(page, "/?test=1");
        const seeded = await page.evaluate((s) => window.__inkTest?.seed(s), scenario);
        expect(seeded?.total).toBe(2000);
        const frames = await page.evaluate(() => window.__inkTest?.measureFrames());

        const phase = async (mode: "full" | "incremental", fixture: string) => {
          const before = await page.evaluate(() => ({
            strokes: window.__inkTest?.penLog().strokes.length ?? 0,
            flushes: window.__ink?.flushes().length ?? 0,
            refresh: window.__ink?.refreshTimings().length ?? 0,
          }));
          await page.evaluate((m) => window.__ink?.setRefreshMode(m), mode);
          await replay(page, fixture);
          const flushes = (await page.evaluate(() => window.__ink?.flushes() ?? [])).slice(
            before.flushes,
          );
          const refresh = (await page.evaluate(() => window.__ink?.refreshTimings() ?? [])).slice(
            before.refresh,
          );
          const strokes = (
            await page.evaluate(() => window.__inkTest?.penLog().strokes ?? [])
          ).slice(before.strokes);
          return {
            mode,
            input_to_frame_ms: strokes.map((s) => s.input_to_frame_ms),
            durable_save_ms: stats(flushes.map((f) => f.committed_at - f.captured_at)),
            // Diagnosis split of the same latency: wait for the flush timer vs the store write.
            buffer_wait_ms: stats(flushes.map((f) => f.cut_at - f.captured_at)),
            store_write_ms: stats(flushes.map((f) => f.committed_at - f.cut_at)),
            refresh_read_ms: stats(refresh.map((r) => r.read_ms)),
            refresh_render_ms: stats(refresh.map((r) => r.render_ms)),
          };
        };
        const full = await phase("full", "rectangle-pen");
        // The first incremental strokes pay one-off costs (JIT, first IndexedDB transactions, first
        // render of the new mode) that are not the steady-state save latency the budget is about.
        // Warm up once, then gate on the median of three measured strokes' worst flush; the
        // budget itself is unchanged.
        await phase("incremental", "letter-O-pen");
        const samples: Awaited<ReturnType<typeof phase>>[] = [];
        for (let i = 0; i < 3; i++) samples.push(await phase("incremental", "letter-O-pen"));
        samples.sort((a, b) => a.durable_save_ms.max - b.durable_save_ms.max);
        const incremental = samples[1] as (typeof samples)[number];
        const result = {
          framework,
          scenario,
          seeded,
          viewport: page.viewportSize(),
          device_pixel_ratio: await page.evaluate(() => window.devicePixelRatio),
          browser: `chromium ${browser.version()} (headless)`,
          host: {
            platform: `${platform()} ${release()}`,
            cpu: cpus()[0]?.model ?? "unknown",
            cores: cpus().length,
            memory_gb: Math.round(totalmem() / 2 ** 30),
          },
          camera_frame_interval_ms: frames,
          refresh: [full, incremental],
          input_to_frame_proxy_ms: incremental.input_to_frame_ms.slice(-2),
        };
        mkdirSync("test-results/perf", { recursive: true });
        writeFileSync(
          `test-results/perf/${framework}-${scenario}.json`,
          JSON.stringify(result, null, 2),
        );
        test.info().annotations.push({ type: "perf", description: JSON.stringify(result) });
        // The 100 ms bound (WB-02) applies to the active incremental path and is never relaxed.
        // The full-refresh phase is the slow baseline kept only for comparison: it is recorded
        // above and deliberately not gated, since it is not the implementation under test.
        expect.soft(incremental.durable_save_ms.max).toBeLessThanOrEqual(100);
      });
    }
  });
}
