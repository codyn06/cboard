import type { JournalDevConfig } from "@cboard/ink-core";
import { expect, test, type Page } from "@playwright/test";
import { ready, replay } from "./ink-contract.js";

/**
 * Durable ink journal against the browser's real IndexedDB (no fake-idb): a reload in the
 * middle of a stroke, an aborted transaction, and a commit whose acknowledgment was lost.
 * Each case reopens the database in a fresh page load and checks that nothing was lost or
 * duplicated and that original points are byte-for-byte what was captured (INV-2).
 * No server is involved; the journal wiring is the dev-only `?journal=1` mode.
 */

const idle: JournalDevConfig = {
  dbName: "",
  baseUrl: "",
  workspaceId: "00000000-0000-7000-8000-000000000001",
  boardId: "00000000-0000-7000-8000-000000000002",
  principalId: "00000000-0000-7000-8000-000000000003",
  csrf: { header: "x-cboard-csrf", token: "unused" },
};

async function openJournalPage(page: Page, dbName: string): Promise<void> {
  await page.context().addInitScript(
    (cfg) => {
      window.__inkJournalConfig = cfg;
    },
    { ...idle, dbName },
  );
  await ready(page, "/?journal=1");
  await page.waitForFunction(() => window.__inkSync !== undefined);
  await page.evaluate(() => window.__inkSync?.ready());
}

const snapshot = (page: Page) =>
  page.evaluate(() => {
    const sync = window.__inkSync;
    if (!sync) throw new Error("journal not open");
    return sync.snapshot();
  });

export function inkJournalContract(app: string): void {
  test.describe(`${app} durable ink journal on real IndexedDB`, () => {
    test("INK_idb_reload_mid_stroke_recovers_interrupted_without_loss_or_duplicates", async ({
      page,
    }) => {
      const dbName = `journal-reload-${String(Date.now())}`;
      await openJournalPage(page, dbName);
      // Stop part-way through the stroke: no pointerup, so the stroke is still open.
      await replay(page, "rectangle-pen", 30);
      await page.waitForFunction(
        async () => ((await window.__inkSync?.snapshot())?.outbox.length ?? 0) > 0,
      );
      const before = await snapshot(page);
      expect(before.strokes).toHaveLength(1);
      expect(before.strokes[0]?.head.end_state).toBe("open");

      await page.reload();
      await page.waitForFunction(() => window.__inkSync !== undefined);
      await page.evaluate(() => window.__inkSync?.ready());
      const after = await snapshot(page);

      expect(after.strokes).toHaveLength(1);
      const [was] = before.strokes;
      const [now] = after.strokes;
      // Recovery seals the unfinished stroke as interrupted and never edits a point.
      expect(now?.head.end_state).toBe("interrupted");
      expect(now?.head.chunk_count).toBeGreaterThanOrEqual(was?.head.chunk_count ?? 1);
      expect(now?.points.slice(0, was?.points.length)).toEqual(was?.points);
      // One envelope per chunk, indexes unique and contiguous, digests matching the chunks.
      expect(after.outbox.map((e) => e.index)).toEqual(
        Array.from({ length: now?.head.chunk_count ?? 0 }, (_, i) => i),
      );
      expect(new Set(after.outbox.map((e) => e.idempotency_key)).size).toBe(after.outbox.length);
      expect(after.seals).toHaveLength(1);
      expect(after.seals[0]).toMatchObject({
        end_state: "interrupted",
        expected_chunk_count: now?.head.chunk_count,
      });
      expect(after.sync[0]).toMatchObject({ status: "active", confirmed_chunks: 0 });
    });

    test("INK_idb_aborted_transaction_leaves_neither_chunk_nor_envelope", async ({ page }) => {
      await openJournalPage(page, `journal-abort-${String(Date.now())}`);
      const result = await page.evaluate(async () => {
        const lab = window.__inkLab;
        const config = window.__inkJournalConfig;
        if (!lab || !config) throw new Error("lab missing");
        const name = `lab-abort-${String(Date.now())}`;
        const open = async (crash = 0) => {
          const backend = new lab.FaultyBackend(await lab.IdbBackend.open(name));
          backend.crashBeforeCommit = crash;
          const journal = new lab.InkJournal(backend, {
            scope: { boardId: config.boardId, frameId: null },
            builder: lab.builder(config),
          });
          return journal;
        };
        const strokeId = crypto.randomUUID();
        const stroke = {
          stroke_id: strokeId,
          pointer_type: "pen" as const,
          coordinate_space: "board",
        };
        const chunk = async (index: number) => {
          const points = [{ x: index, y: 1, t: index * 10, pressure: 0.5 }];
          return {
            stroke_id: strokeId,
            index,
            id: crypto.randomUUID(),
            points,
            digest: await lab.chunkDigest(points),
          };
        };
        const first = await open();
        await first.append(stroke, await chunk(0), null);
        const second = await open(1);
        const c1 = await chunk(1);
        let aborted = false;
        try {
          await second.append(stroke, c1, null);
        } catch {
          aborted = true;
        }
        const reopened = await open();
        const mid = {
          chunks: (await reopened.chunks(strokeId)).length,
          outbox: (await reopened.outbox(strokeId)).length,
          head: (await reopened.stroke(strokeId))?.head.chunk_count,
        };
        await reopened.append(stroke, c1, null);
        const end = {
          chunks: (await reopened.chunks(strokeId)).length,
          outbox: (await reopened.outbox(strokeId)).length,
          head: (await reopened.stroke(strokeId))?.head.chunk_count,
        };
        return { aborted, mid, end };
      });
      expect(result.aborted).toBe(true);
      expect(result.mid).toEqual({ chunks: 1, outbox: 1, head: 1 });
      expect(result.end).toEqual({ chunks: 2, outbox: 2, head: 2 });
    });

    test("INK_idb_commit_with_lost_acknowledgment_is_idempotent_on_retry", async ({ page }) => {
      await openJournalPage(page, `journal-lost-${String(Date.now())}`);
      const result = await page.evaluate(async () => {
        const lab = window.__inkLab;
        const config = window.__inkJournalConfig;
        if (!lab || !config) throw new Error("lab missing");
        const backend = new lab.FaultyBackend(
          await lab.IdbBackend.open(`lab-lost-${String(Date.now())}`),
        );
        const journal = new lab.InkJournal(backend, {
          scope: { boardId: config.boardId, frameId: null },
          builder: lab.builder(config),
        });
        const strokeId = crypto.randomUUID();
        const stroke = {
          stroke_id: strokeId,
          pointer_type: "pen" as const,
          coordinate_space: "board",
        };
        const points = [{ x: 3, y: 4, t: 0, pressure: 0.5 }];
        const chunk = {
          stroke_id: strokeId,
          index: 0,
          id: crypto.randomUUID(),
          points,
          digest: await lab.chunkDigest(points),
        };
        backend.crashAfterCommit = 1;
        let reportedFailure = false;
        try {
          await journal.append(stroke, chunk, null);
        } catch {
          reportedFailure = true;
        }
        const landed = await journal.outbox(strokeId);
        // The recorder retries the identical write; it must change nothing.
        await journal.append(stroke, chunk, null);
        const again = await journal.outbox(strokeId);
        return {
          reportedFailure,
          landed: landed.length,
          again: again.length,
          sameBytes: landed[0]?.envelope_json === again[0]?.envelope_json,
          chunks: (await journal.chunks(strokeId)).map((c) => c.points),
        };
      });
      expect(result).toEqual({
        reportedFailure: true,
        landed: 1,
        again: 1,
        sameBytes: true,
        chunks: [[{ x: 3, y: 4, t: 0, pressure: 0.5 }]],
      });
    });

    test("INK_idb_reopened_after_reload_recovers_an_open_stroke_exactly_once", async ({ page }) => {
      await openJournalPage(page, `journal-open-${String(Date.now())}`);
      const strokeId = await page.evaluate(async () => {
        const lab = window.__inkLab;
        const config = window.__inkJournalConfig;
        if (!lab || !config) throw new Error("lab missing");
        const journal = new lab.InkJournal(await lab.IdbBackend.open("lab-reopen"), {
          scope: { boardId: config.boardId, frameId: null },
          builder: lab.builder(config),
        });
        const id = crypto.randomUUID();
        const points = [
          { x: 1.25, y: 2.5, t: 0, pressure: 0.4 },
          { x: 2.5, y: 3.75, t: 8, pressure: 0.6 },
        ];
        await journal.append(
          { stroke_id: id, pointer_type: "pen", coordinate_space: "board" },
          {
            stroke_id: id,
            index: 0,
            id: crypto.randomUUID(),
            points,
            digest: await lab.chunkDigest(points),
          },
          null,
        );
        return id;
      });
      await page.reload();
      await page.waitForFunction(() => window.__inkLab !== undefined);
      const recovered = await page.evaluate(async (id) => {
        const lab = window.__inkLab;
        const config = window.__inkJournalConfig;
        if (!lab || !config) throw new Error("lab missing");
        const journal = new lab.InkJournal(await lab.IdbBackend.open("lab-reopen"), {
          scope: { boardId: config.boardId, frameId: null },
          builder: lab.builder(config),
        });
        const first = await journal.recover();
        const second = await journal.recover();
        const stored = await journal.stroke(id);
        return { first, second, end: stored?.head.end_state, points: stored?.points };
      }, strokeId);
      expect(recovered.first).toEqual([strokeId]);
      expect(recovered.second).toEqual([]);
      expect(recovered.end).toBe("interrupted");
      expect(recovered.points).toEqual([
        { x: 1.25, y: 2.5, t: 0, pressure: 0.4 },
        { x: 2.5, y: 3.75, t: 8, pressure: 0.6 },
      ]);
    });
  });
}
