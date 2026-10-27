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
    for (const scenario of ["offscreen", "dense"] as Scenario[]) {
      test(`PERF_${scenario}_2000_objects`, async ({ page, browser }) => {
        test.setTimeout(240_000);
        await ready(page, "/?test=1");
        const seeded = await page.evaluate((s) => window.__inkTest?.seed(s), scenario);
        expect(seeded?.total).toBe(2000);
        const frames = await page.evaluate(() => window.__inkTest?.measureFrames());

        const phase = async (mode: "full" | "incremental", fixture: string) => {
          const before = await page.evaluate(() => ({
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
          return {
            mode,
            durable_save_ms: stats(flushes.map((f) => f.committed_at - f.captured_at)),
            refresh_read_ms: stats(refresh.map((r) => r.read_ms)),
            refresh_render_ms: stats(refresh.map((r) => r.render_ms)),
          };
        };
        const full = await phase("full", "rectangle-pen");
        const incremental = await phase("incremental", "letter-O-pen");
        const log = await page.evaluate(() => window.__inkTest?.penLog());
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
          input_to_frame_proxy_ms: log?.strokes.slice(-2).map((s) => s.input_to_frame_ms) ?? [],
        };
        mkdirSync("test-results/perf", { recursive: true });
        writeFileSync(
          `test-results/perf/${framework}-${scenario}.json`,
          JSON.stringify(result, null, 2),
        );
        test.info().annotations.push({ type: "perf", description: JSON.stringify(result) });
        // Recorded, not tuned: the contract bound is reported, softly.
        expect.soft(full.durable_save_ms.max).toBeLessThanOrEqual(100);
        expect.soft(incremental.durable_save_ms.max).toBeLessThanOrEqual(100);
      });
    }
  });
}
