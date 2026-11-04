import type {} from "./board-hook.js";
import {
  expect,
  test,
  type Browser,
  type BrowserContextOptions,
  type Page,
} from "@playwright/test";
import { mkdirSync, writeFileSync } from "node:fs";
import { cpus, platform, release, totalmem } from "node:os";
import { shapeGrid } from "./board-fake-server.js";
import { PROJECT, startBoardsStack, type BoardsStack } from "./boards-stack.js";

/**
 * T5 canvas gate (owner, 2026-11-03) and the sync measurements, against the PRODUCTION build of
 * apps/web (vite build + preview) so Excalidraw runs its production bundle.
 *
 * Canvas: headless Chromium, 1440x900, DPR 1, 3 runs per tier (fresh page each), camera moved
 * one step per animation frame with updateScene (the method of the earlier prototype evidence),
 * rAF-to-rAF intervals recorded. Gate = median over runs of each run's p95 (and p50 for 500).
 *
 * Sync: runs against the fake board server by default. To run against a real server set
 * CBOARD_SYNC_BOARD_URL (absolute board page URL) and CBOARD_SYNC_STORAGE_STATE (a Playwright
 * storage-state file holding an editor session for that origin). The fake server's numbers
 * say nothing about the real server and are reported as fake-server-only.
 */
const RUNS = 3;
const FRAMES = 240;

interface Stats {
  n: number;
  mean: number;
  p50: number;
  p95: number;
  p99: number;
  max: number;
}
function stats(values: readonly number[]): Stats {
  const v = [...values].sort((a, b) => a - b);
  const at = (q: number) => v[Math.min(v.length - 1, Math.floor(q * v.length))] ?? NaN;
  const mean = v.reduce((s, x) => s + x, 0) / Math.max(1, v.length);
  return { n: v.length, mean, p50: at(0.5), p95: at(0.95), p99: at(0.99), max: v.at(-1) ?? NaN };
}
const median = (values: readonly number[]) => stats(values).p50;

function host() {
  return {
    platform: `${platform()} ${release()}`,
    cpu: cpus()[0]?.model ?? "unknown",
    cores: cpus().length,
    memory_gb: Math.round(totalmem() / 2 ** 30),
  };
}

function write(name: string, value: unknown) {
  mkdirSync("test-results/perf", { recursive: true });
  writeFileSync(`test-results/perf/${name}.json`, JSON.stringify(value, null, 2));
  test.info().annotations.push({ type: "perf", description: `test-results/perf/${name}.json` });
}

let stack: BoardsStack | null = null;
const syncTarget = process.env["CBOARD_SYNC_BOARD_URL"];
const syncState = process.env["CBOARD_SYNC_STORAGE_STATE"];

test.beforeAll(async () => {
  test.setTimeout(300_000);
  stack = await startBoardsStack("preview");
});
test.afterAll(async () => {
  await stack?.close();
});

function requireStack(): BoardsStack {
  if (!stack) throw new Error("stack not started");
  return stack;
}

async function open(
  browser: Browser,
  url: string,
  options: BrowserContextOptions,
  user: string | null,
): Promise<Page> {
  const context = await browser.newContext({
    viewport: { width: 1440, height: 900 },
    deviceScaleFactor: 1,
    ...options,
  });
  if (user !== null && stack && !syncTarget) await stack.as(context, user);
  const page = await context.newPage();
  await page.goto(url);
  await expect(page.getByTestId("connection")).toHaveText("Live", { timeout: 60_000 });
  return page;
}

const TIERS = [
  {
    name: "500-in-view",
    board: "h-perf-500",
    grid: { count: 500, columns: 25, width: 36, height: 28, gapX: 8, gapY: 12 },
    path: "jiggle" as const,
    gate: { p95: 33, p50: 17 },
  },
  {
    name: "2000-offscreen",
    board: "h-perf-2000-offscreen",
    grid: { count: 2000, columns: 50, width: 120, height: 90, gapX: 480, gapY: 510 },
    path: "sweep" as const,
    gate: { p95: 33 },
  },
  {
    name: "2000-dense",
    board: "h-perf-2000-dense",
    grid: { count: 2000, columns: 50, width: 18, height: 14, gapX: 4, gapY: 6 },
    path: "jiggle" as const,
    gate: null,
  },
];

test.describe("boards: canvas gate (production build)", () => {
  for (const tier of TIERS) {
    test(`canvas ${tier.name}`, async ({ browser }) => {
      test.setTimeout(300_000);
      const s = requireStack();
      s.fake.seed(tier.board, shapeGrid({ ...tier.grid, prefix: tier.name }));
      const runs = [];
      for (let run = 0; run < RUNS; run++) {
        const page = await open(
          browser,
          `${s.webOrigin}/projects/${PROJECT}/boards/${tier.board}`,
          {},
          "viewer",
        );
        await expect
          .poll(() => page.evaluate(() => window.__cboardBoard?.api.getSceneElements().length))
          .toBe(tier.grid.count);
        await page.waitForTimeout(1000);
        const result = await page.evaluate(
          async ({ frames, path }) => {
            const hook = window.__cboardBoard;
            if (!hook) throw new Error("no test hook");
            const { api } = hook;
            const start = api.getAppState();
            const visible = api.getSceneElements().filter((el) => {
              const left = el.x + start.scrollX;
              const top = el.y + start.scrollY;
              return (
                left + el.width > 0 &&
                top + el.height > 0 &&
                left < start.width / start.zoom.value &&
                top < start.height / start.zoom.value
              );
            }).length;
            const stamps: number[] = [];
            await new Promise<void>((resolve) => {
              let i = 0;
              const step = (t: number) => {
                stamps.push(t);
                if (i >= frames) {
                  resolve();
                  return;
                }
                const dx = path === "sweep" ? -i * 8 : 40 * Math.sin(i / 10);
                const dy = path === "sweep" ? -i * 5 : 30 * Math.cos(i / 13);
                api.updateScene({
                  appState: { scrollX: start.scrollX + dx, scrollY: start.scrollY + dy },
                });
                i++;
                requestAnimationFrame(step);
              };
              requestAnimationFrame(step);
            });
            return {
              intervals: stamps.slice(1).map((t, k) => t - (stamps[k] ?? t)),
              visibleAtStart: visible,
              canvas: { width: start.width, height: start.height },
              dpr: window.devicePixelRatio,
            };
          },
          { frames: FRAMES, path: tier.path },
        );
        runs.push({ run: run + 1, ...result, stats: stats(result.intervals) });
        await page.context().close();
      }
      const p95 = median(runs.map((r) => r.stats.p95));
      const p50 = median(runs.map((r) => r.stats.p50));
      const evidence = {
        gate: "T5 canvas gate (owner 2026-11-03): median over runs of per-run p95/p50",
        mode: "viewer: read-only view mode (viewModeEnabled), socket connected, no edits",
        tier: tier.name,
        elements: tier.grid.count,
        layout: tier.grid,
        camera: {
          method: "api.updateScene scrollX/scrollY once per rAF",
          path: tier.path,
          frames: FRAMES,
        },
        build: "vite build (production Excalidraw bundle), served by vite preview",
        viewport: { width: 1440, height: 900 },
        browser: `chromium ${browser.version()} (headless)`,
        host: host(),
        runs: runs.map((r) => ({
          run: r.run,
          dpr: r.dpr,
          canvas: r.canvas,
          visible_at_start: r.visibleAtStart,
          frame_interval_ms: r.stats,
          long_frames_over_33ms: r.intervals.filter((x) => x > 33).length,
        })),
        median_of_run_p95_ms: p95,
        median_of_run_p50_ms: p50,
        thresholds: tier.gate,
        passed:
          tier.gate === null
            ? null
            : p95 <= tier.gate.p95 && (!("p50" in tier.gate) || p50 <= tier.gate.p50),
        at: new Date().toISOString(),
      };
      write(`boards-canvas-${tier.name}`, evidence);
      for (const r of runs) expect(r.dpr).toBe(1);
      if (tier.gate) {
        expect.soft(p95, "median of per-run p95 (ms)").toBeLessThanOrEqual(tier.gate.p95);
        if ("p50" in tier.gate)
          expect.soft(p50, "median of per-run p50 (ms)").toBeLessThanOrEqual(tier.gate.p50);
      }
    });
  }
});

test.describe("boards: sync measurements", () => {
  test("ack latency, second-context visibility and lost edits over 1,000 ops", async ({
    browser,
  }) => {
    test.setTimeout(300_000);
    const s = syncTarget ? null : requireStack();
    const url = syncTarget ? syncTarget : `${s?.webOrigin ?? ""}/projects/${PROJECT}/boards/h-sync`;
    const options: BrowserContextOptions = syncState ? { storageState: syncState } : {};
    const a = await open(browser, url, options, "editor-a");
    const b = await open(browser, url, options, "editor-b");
    const rounds = 100;
    const perRound = 10;
    // A edits through the Excalidraw API exactly like UI edits: new versions in the scene,
    // picked up by onChange and batched by the binding. 20 rounds create 10 rectangles each,
    // 80 rounds move 10 of them: 1,000 element edits, one ops batch per round.
    const edits = await a.evaluate(
      async ({ rounds, perRound }) => {
        const hook = window.__cboardBoard;
        if (!hook) throw new Error("no test hook");
        const { api, convertToExcalidrawElements, CaptureUpdateAction } = hook;
        const tag = Math.random().toString(36).slice(2, 8);
        const created: string[] = [];
        const log: { id: string; version: number; at: number }[] = [];
        const now = () => performance.timeOrigin + performance.now();
        for (let r = 0; r < rounds; r++) {
          const scene = api.getSceneElementsIncludingDeleted();
          let next;
          let touched;
          if (r < 20) {
            const fresh = convertToExcalidrawElements(
              Array.from({ length: perRound }, (_, k) => ({
                type: "rectangle" as const,
                id: `sync-${tag}-${String(r * perRound + k)}`,
                x: (k % 10) * 60,
                y: r * 50,
                width: 50,
                height: 40,
              })),
            );
            touched = fresh.map((el) => el.id);
            created.push(...touched);
            next = [...scene, ...fresh];
          } else {
            const pick = new Set(
              Array.from(
                { length: perRound },
                (_, k) => created[(r * 7 + k * 13) % created.length],
              ),
            );
            touched = [...pick].filter((id): id is string => id !== undefined);
            next = scene.map((el) =>
              pick.has(el.id)
                ? {
                    ...el,
                    x: el.x + 3,
                    version: el.version + 1,
                    versionNonce: Math.floor(Math.random() * 2 ** 31),
                    updated: Date.now(),
                  }
                : el,
            );
          }
          const at = now();
          api.updateScene({ elements: next, captureUpdate: CaptureUpdateAction.IMMEDIATELY });
          const byId = new Map(api.getSceneElementsIncludingDeleted().map((el) => [el.id, el]));
          for (const id of touched) {
            const el = byId.get(id);
            if (el) log.push({ id, version: el.version, at });
          }
          await new Promise((resolve) => setTimeout(resolve, 60));
        }
        return { created, log };
      },
      { rounds, perRound },
    );
    await expect
      .poll(() => a.evaluate(() => window.__cboardBoard?.sync.currentStatus().unacked), {
        timeout: 60_000,
      })
      .toBe(0);
    const aState = await a.evaluate((ids) => {
      const hook = window.__cboardBoard;
      const byId = new Map(
        (hook?.api.getSceneElementsIncludingDeleted() ?? []).map((el) => [el.id, el.version]),
      );
      return {
        metrics: hook?.sync.metrics ?? null,
        finals: ids.map((id) => ({ id, version: byId.get(id) ?? -1 })),
      };
    }, edits.created);
    if (!aState.metrics) throw new Error("no metrics");
    // B's arrival time per (id, version).
    await b.waitForTimeout(1000);
    const received = await b.evaluate(() => window.__cboardBoard?.sync.metrics.received ?? []);
    const arrival = new Map<string, number>();
    for (const r of received) {
      const key = `${r.id}@${String(r.version)}`;
      if (!arrival.has(key)) arrival.set(key, r.at);
    }
    const visibility: number[] = [];
    let unseen = 0;
    for (const e of edits.log) {
      const at = arrival.get(`${e.id}@${String(e.version)}`);
      if (at === undefined) unseen++;
      else visibility.push(at - e.at);
    }
    // A third, fresh context reads the board back: every final version must be there.
    const c = await open(browser, url, options, "viewer");
    const cVersions = await c.evaluate(() =>
      Object.fromEntries(
        (window.__cboardBoard?.api.getSceneElementsIncludingDeleted() ?? []).map((el) => [
          el.id,
          el.version,
        ]),
      ),
    );
    const bVersions = await b.evaluate(() =>
      Object.fromEntries(
        (window.__cboardBoard?.api.getSceneElementsIncludingDeleted() ?? []).map((el) => [
          el.id,
          el.version,
        ]),
      ),
    );
    const lost = aState.finals.filter((f) => cVersions[f.id] !== f.version).length;
    const lostInB = aState.finals.filter((f) => bVersions[f.id] !== f.version).length;
    const acks = stats(aState.metrics.acks.map((x) => x.ms));
    const vis = stats(visibility);
    const evidence = {
      server: syncTarget ? { kind: "external", url: syncTarget } : { kind: "fake-server-only" },
      caveat: syncTarget
        ? "measured against the given server"
        : "In-process fake board server (tests/browser/board-fake-server.ts): no database, no auth, same host. Says nothing about the real T4 server.",
      element_edits: edits.log.length,
      ops_batches: aState.metrics.acks.length,
      batch_sizes: stats(aState.metrics.acks.map((x) => x.size)),
      ack_ms: acks,
      second_context_visibility_ms: vis,
      visibility_definition:
        "A's updateScene call to B's receipt of that (id, version) via delta; includes the 40 ms batch interval",
      unseen_in_second_context: unseen,
      lost_edits_fresh_context: lost,
      lost_edits_second_context: lostInB,
      thresholds: { ack_p95_ms: 150, visibility_p95_ms: 500, lost_edits: 0 },
      browser: `chromium ${browser.version()} (headless)`,
      host: host(),
      at: new Date().toISOString(),
    };
    write(syncTarget ? "boards-sync-external" : "boards-sync-fake-server", evidence);
    expect(edits.log.length).toBe(rounds * perRound);
    expect.soft(acks.p95, "ack p95 ms").toBeLessThanOrEqual(150);
    expect.soft(vis.p95, "visibility p95 ms").toBeLessThanOrEqual(500);
    expect.soft(unseen, "edits never seen in B").toBe(0);
    expect(lost, "lost edits (fresh context)").toBe(0);
    for (const page of [a, b, c]) await page.context().close();
  });
});
