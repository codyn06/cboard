import type { OperationEnvelope } from "@cboard/contracts";
import { expect, test, type BrowserContext, type Page } from "@playwright/test";
import { ready, replay } from "./ink-contract.js";
import { inkServerEnv, startInkServer, type InkServer } from "./ink-server.js";

/**
 * Offline ink survives an unrelated Board edit (INV-2), in a real browser against a real API
 * and database. The page draws with its network cut, another session edits the Board, the page
 * reloads and reconnects, and the original points must arrive unchanged. The network is cut in
 * the test's request proxy (the page's `/v1/**` calls are served from the API process), so the
 * browser itself stays up and keeps its IndexedDB.
 */

const env = inkServerEnv();
/** Replaced by the proxy: the API sees its own host, a same-origin proof and the session. */
const HOP_HEADERS: ReadonlySet<string> = new Set(["host", "origin", "cookie"]);
const LEGACY_FLAG = "test.legacyBoardRevision";

/** True for a request body whose idempotency key is a re-derived (":g<n>") one. */
function isReplacement(body: string | null): boolean {
  if (body === null) return false;
  try {
    const key = (JSON.parse(body) as { idempotency_key?: unknown }).idempotency_key;
    return typeof key === "string" && /:g[0-9]+$/.test(key);
  } catch {
    return false;
  }
}

async function proxyApi(context: BrowserContext, server: InkServer): Promise<void> {
  await context.route("**/v1/**", async (route) => {
    const request = route.request();
    if (server.cutOnReplacement && isReplacement(request.postData())) {
      // The replacement was durably queued; its send fails as if the tab died or went offline.
      server.offline = true;
    }
    if (server.offline) {
      await route.abort("internetdisconnected");
      return;
    }
    const url = new URL(request.url());
    const headers = Object.fromEntries(
      Object.entries(request.headers()).filter(([name]) => !HOP_HEADERS.has(name)),
    );
    const response = await route.fetch({
      url: `${server.origin}${url.pathname}${url.search}`,
      headers: { ...headers, cookie: server.cookie, origin: server.origin },
    });
    await route.fulfill({ response });
  });
}

async function configure(
  context: BrowserContext,
  config: ReturnType<InkServer["config"]>,
): Promise<void> {
  // The page may also be told, per tab, to cut legacy Board-bound envelopes. Init scripts have
  // no defined order, so the choice is a sessionStorage flag rather than a second script.
  await context.addInitScript(
    ([cfg, flag]) => {
      const legacy = sessionStorage.getItem(flag);
      window.__inkJournalConfig =
        legacy === null ? cfg : { ...cfg, legacyBoardRevision: Number(legacy) };
    },
    [config, LEGACY_FLAG] as const,
  );
}

async function journalReady(page: Page): Promise<void> {
  await page.waitForFunction(() => window.__inkSync !== undefined);
  await page.evaluate(() => window.__inkSync?.ready());
}

const targetKinds = (envelopeJson: string | null): string[] =>
  (JSON.parse(envelopeJson ?? "null") as OperationEnvelope).targets.map((t) => t.kind);

const snapshot = (page: Page) =>
  page.evaluate(() => {
    const sync = window.__inkSync;
    if (!sync) throw new Error("journal not open");
    return sync.snapshot();
  });

const syncAll = (page: Page) =>
  page.evaluate(() => {
    const sync = window.__inkSync;
    if (!sync) throw new Error("journal not open");
    return sync.syncAll(true);
  });

export function inkOfflineContract(app: string): void {
  test.describe(`${app} offline ink across board edits`, () => {
    let server: InkServer;
    test.beforeAll(async () => {
      // These are the recovery guarantees for queued ink: never skipped, so a missing database
      // is a failure, not a silent pass.
      if (!env) {
        throw new Error(
          "ink recovery specs need CBOARD_PG_ADMIN_URL, CBOARD_PG_OWNER_URL and " +
            "CBOARD_PG_RUNTIME_URL; run them with npm run test:browser:isolated",
        );
      }
      server = await startInkServer(env);
    });
    test.afterAll(async () => {
      if (env) await server.close();
    });
    test.beforeEach(() => {
      server.offline = false;
      server.cutOnReplacement = false;
    });

    async function drawOffline(page: Page, dbName: string, legacy: boolean): Promise<void> {
      await proxyApi(page.context(), server);
      await configure(page.context(), server.config(dbName));
      server.offline = true;
      await ready(page, "/?journal=1");
      if (legacy) {
        await page.evaluate(
          ([flag, revision]) => {
            sessionStorage.setItem(flag, revision);
          },
          [LEGACY_FLAG, String(await server.boardRevision())] as const,
        );
        await page.reload();
      }
      await journalReady(page);
      await replay(page, "rectangle-pen");
      await replay(page, "letter-O-pen");
      await page.waitForFunction(
        async () => ((await window.__inkSync?.snapshot())?.outbox.length ?? 0) >= 2,
      );
    }

    test("INK_offline_ink_syncs_unchanged_after_an_unrelated_board_edit", async ({ page }) => {
      await drawOffline(page, `offline-edit-${String(Date.now())}`, false);
      const offline = await syncAll(page);
      expect(offline.every((o) => o.status === "pending" && o.retry)).toBe(true);
      const drawn = await snapshot(page);
      expect(drawn.strokes).toHaveLength(2);
      expect(drawn.outbox.every((e) => e.state === "pending")).toBe(true);

      // Another session edits the Board while this one is offline.
      const revision = await server.editBoard();
      expect(revision).toBeGreaterThan(1);

      await page.reload();
      await journalReady(page);
      server.offline = false;
      const outcomes = await syncAll(page);
      expect(outcomes.map((o) => o.status)).toEqual(["synced", "synced"]);

      const synced = await snapshot(page);
      expect(synced.sync.every((s) => s.status === "active" && s.quarantine === null)).toBe(true);
      expect(
        synced.outbox.every((e) => e.state === "confirmed" && e.generation === undefined),
      ).toBe(true);
      for (const stroke of drawn.strokes) {
        const id = stroke.head.stroke_id;
        // Local original ink is unchanged by the reload and by syncing.
        expect(synced.strokes.find((s) => s.head.stroke_id === id)?.points).toEqual(stroke.points);
        const remote = await server.stroke(id);
        expect(remote?.end_state).toBe("completed");
        expect(remote?.points.flat()).toEqual(stroke.points);
      }
    });

    test("INK_offline_board_bound_envelopes_are_rederived_not_stranded", async ({ page }) => {
      const dbName = `offline-legacy-${String(Date.now())}`;
      await drawOffline(page, dbName, true);
      const drawn = await snapshot(page);
      for (const e of drawn.outbox) {
        expect(targetKinds(e.envelope_json)).toEqual(["Stroke", "Board"]);
      }
      await server.editBoard();

      // The upgraded app opens the same journal with the current envelope builder.
      await page.evaluate((flag) => {
        sessionStorage.removeItem(flag);
      }, LEGACY_FLAG);
      await page.reload();
      await journalReady(page);
      server.offline = false;
      const outcomes = await syncAll(page);
      expect(outcomes.map((o) => o.status)).toEqual(["synced", "synced"]);

      const synced = await snapshot(page);
      // A stale Board precondition alone never quarantines.
      expect(synced.sync.every((s) => s.status === "active" && s.quarantine === null)).toBe(true);
      for (const entry of synced.outbox) {
        expect(entry.generation).toBe(1);
        const old = drawn.outbox.find(
          (e) => e.stroke_id === entry.stroke_id && e.index === entry.index,
        );
        expect(entry.superseded_keys).toEqual([old?.idempotency_key]);
        expect(entry.idempotency_key).toBe(`${old?.idempotency_key ?? ""}:g1`);
        // The old key keeps the terminal answer the server recorded for it.
        expect(await server.outcomeOf(old?.idempotency_key ?? "")).toBe("CONFLICTED");
        expect(await server.outcomeOf(entry.idempotency_key ?? "")).toBe("ACCEPTED");
      }
      for (const stroke of drawn.strokes) {
        const id = stroke.head.stroke_id;
        expect(synced.strokes.find((s) => s.head.stroke_id === id)?.points).toEqual(stroke.points);
        expect((await server.stroke(id))?.points.flat()).toEqual(stroke.points);
      }
    });

    test("INK_interrupted_and_repeated_recovery_keeps_one_replacement_per_chunk", async ({
      page,
    }) => {
      await drawOffline(page, `offline-interrupted-${String(Date.now())}`, true);
      const drawn = await snapshot(page);
      await server.editBoard();
      await page.evaluate((flag) => {
        sessionStorage.removeItem(flag);
      }, LEGACY_FLAG);
      await page.reload();
      await journalReady(page);

      // The replacement is written, then the connection dies before it is sent.
      server.offline = false;
      server.cutOnReplacement = true;
      const cut = await syncAll(page);
      expect(cut.every((o) => o.status === "pending" && o.retry)).toBe(true);
      server.cutOnReplacement = false;
      const interrupted = await snapshot(page);
      const queued = interrupted.outbox.filter((e) => e.generation === 1);
      expect(queued.length).toBeGreaterThan(0);
      for (const entry of queued) {
        const old = drawn.outbox.find(
          (e) => e.stroke_id === entry.stroke_id && e.index === entry.index,
        );
        expect(entry.state).toBe("pending");
        expect(entry.original_envelope_json).toBe(old?.envelope_json);
        expect(entry.superseded_keys).toEqual([old?.idempotency_key]);
        expect(targetKinds(entry.envelope_json)).toEqual(["Stroke"]);
      }

      // Restart, finish, then run recovery again: nothing is re-derived or re-sent.
      await page.reload();
      await journalReady(page);
      server.offline = false;
      expect((await syncAll(page)).map((o) => o.status)).toEqual(["synced", "synced"]);
      const done = await snapshot(page);
      expect((await syncAll(page)).map((o) => o.status)).toEqual(["synced", "synced"]);
      expect((await snapshot(page)).outbox).toEqual(done.outbox);
      for (const entry of done.outbox) {
        expect(entry.state).toBe("confirmed");
        expect(entry.generation).toBe(1);
        expect(entry.superseded_keys).toHaveLength(1);
        expect(entry.idempotency_key).toBe(`${entry.superseded_keys?.[0] ?? ""}:g1`);
        expect(await server.outcomeOf(entry.idempotency_key ?? "")).toBe("ACCEPTED");
      }
      for (const stroke of drawn.strokes) {
        const id = stroke.head.stroke_id;
        expect((await server.stroke(id))?.points.flat()).toEqual(stroke.points);
      }
    });
  });
}
