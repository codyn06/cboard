import { existsSync } from "node:fs";
import { readFile } from "node:fs/promises";
import { dirname, extname, join, normalize, sep } from "node:path";
import { fileURLToPath } from "node:url";
import { chromium, type Browser, type BrowserContext } from "playwright-core";

/**
 * Board snapshots (T8): a headless Chromium page that bundles the same Excalidraw build as the
 * web app exports SVG. Local-only runtime decision (2026-11-04): the browser is the one Playwright
 * installed; when it or the built page is missing, renders fail with SNAPSHOT_UNAVAILABLE so
 * callers fall back to scene JSON and digest.
 */
export type SnapshotErrorCode =
  "SNAPSHOT_UNAVAILABLE" | "SNAPSHOT_TIMEOUT" | "SNAPSHOT_BUSY" | "SNAPSHOT_FAILED";

export class SnapshotError extends Error {
  constructor(
    readonly code: SnapshotErrorCode,
    message: string,
  ) {
    super(message);
    this.name = "SnapshotError";
  }
}

export interface SnapshotFile {
  id: string;
  mimeType: string;
  dataURL: string;
}
export interface SnapshotScene {
  elements: unknown[];
  files?: SnapshotFile[];
}
export interface SnapshotResult {
  svg: string;
  /** Non-deleted elements drawn. */
  element_count: number;
  width: number;
  height: number;
}
export interface SnapshotRenderer {
  renderSvg(scene: SnapshotScene): Promise<SnapshotResult>;
  close(): Promise<void>;
}
export interface SnapshotRendererOptions {
  /** Built page directory (`npm run build:page -w @cboard/board-snapshot`). */
  pageDir?: string;
  /** Chromium binary; default is Playwright's installed headless shell. */
  executablePath?: string;
  /** Whole-render deadline, including page load. */
  timeoutMs?: number;
  maxConcurrent?: number;
  maxQueued?: number;
}

/** Never resolvable, so nothing can leave the sandboxed page. */
const ORIGIN = "http://snapshot.cboard.invalid";
const TYPES: Record<string, string> = {
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".woff2": "font/woff2",
  ".wasm": "application/wasm",
  ".json": "application/json",
};

/** `<package>/dist/page`, from both `src/` (tests) and `dist/` (runtime). */
export const defaultPageDir = join(dirname(fileURLToPath(import.meta.url)), "..", "dist", "page");

export function createSnapshotRenderer(options: SnapshotRendererOptions = {}): SnapshotRenderer {
  const pageDir = normalize(options.pageDir ?? defaultPageDir);
  const timeoutMs = options.timeoutMs ?? 15_000;
  const maxConcurrent = options.maxConcurrent ?? 2;
  const maxQueued = options.maxQueued ?? 8;
  const cache = new Map<string, Buffer>();
  const waiters: (() => void)[] = [];
  let active = 0;
  let browser: Promise<Browser> | null = null;
  let closed = false;

  function launch(): Promise<Browser> {
    browser ??= chromium
      .launch({
        headless: true,
        ...(options.executablePath ? { executablePath: options.executablePath } : {}),
      })
      .then(
        (b) => {
          b.once("disconnected", () => {
            browser = null;
          });
          return b;
        },
        () => {
          browser = null;
          throw new SnapshotError("SNAPSHOT_UNAVAILABLE", "Headless Chromium is not available.");
        },
      );
    return browser;
  }

  async function asset(pathname: string): Promise<Buffer | null> {
    const file = normalize(join(pageDir, pathname === "/" ? "index.html" : pathname));
    if (!file.startsWith(pageDir + sep)) return null;
    const hit = cache.get(file);
    if (hit) return hit;
    try {
      const body = await readFile(file);
      cache.set(file, body);
      return body;
    } catch {
      return null;
    }
  }

  async function slot() {
    if (active < maxConcurrent) {
      active++;
      return;
    }
    if (waiters.length >= maxQueued)
      throw new SnapshotError("SNAPSHOT_BUSY", "Too many snapshot renders in progress.");
    await new Promise<void>((resolve) => waiters.push(resolve));
  }
  function release() {
    const next = waiters.shift();
    if (next) next();
    else active--;
  }

  async function render(context: BrowserContext, scene: SnapshotScene): Promise<SnapshotResult> {
    await context.route("**/*", async (route) => {
      const url = new URL(route.request().url());
      const body = url.origin === ORIGIN ? await asset(decodeURIComponent(url.pathname)) : null;
      if (!body) {
        await route.abort("blockedbyclient");
        return;
      }
      await route.fulfill({
        status: 200,
        body,
        contentType: TYPES[extname(url.pathname)] ?? "text/html; charset=utf-8",
      });
    });
    const page = await context.newPage();
    await page.goto(`${ORIGIN}/`, { waitUntil: "load" });
    await page.waitForFunction(() => (globalThis as unknown as PageGlobals).cboardReady === true);
    return page.evaluate(
      (input) => {
        const fn = (globalThis as unknown as PageGlobals).cboardRender;
        if (!fn) throw new Error("renderer missing");
        return fn(input);
      },
      {
        elements: scene.elements,
        files: scene.files ?? [],
        padding: 16,
        background: "#ffffff",
      },
    );
  }

  return {
    async renderSvg(scene) {
      if (closed) throw new SnapshotError("SNAPSHOT_UNAVAILABLE", "Snapshot renderer is closed.");
      if (!existsSync(join(pageDir, "index.html")))
        throw new SnapshotError("SNAPSHOT_UNAVAILABLE", "Snapshot page is not built.");
      await slot();
      const held: { context: BrowserContext | null; done: boolean } = {
        context: null,
        done: false,
      };
      let work: Promise<SnapshotResult> | undefined;
      let timer: NodeJS.Timeout | undefined;
      try {
        const deadline = new Promise<never>((_, reject) => {
          timer = setTimeout(() => {
            reject(new SnapshotError("SNAPSHOT_TIMEOUT", "Snapshot render timed out."));
          }, timeoutMs);
        });
        work = (async () => {
          const b = await launch();
          const context = await b.newContext({
            javaScriptEnabled: true,
            serviceWorkers: "block",
            acceptDownloads: false,
            viewport: { width: 800, height: 600 },
          });
          held.context = context;
          // A deadline that fired during launch must not leave a context behind.
          if (held.done) throw new SnapshotError("SNAPSHOT_TIMEOUT", "Snapshot render timed out.");
          return render(context, scene);
        })();
        work.catch(() => undefined);
        return await Promise.race([work, deadline]);
      } catch (error) {
        if (error instanceof SnapshotError) throw error;
        throw new SnapshotError("SNAPSHOT_FAILED", "Snapshot render failed.");
      } finally {
        clearTimeout(timer);
        held.done = true;
        if (held.context) await held.context.close().catch(() => undefined);
        else if (work)
          void work
            .then(
              () => undefined,
              () => undefined,
            )
            .then(() => held.context?.close())
            .catch(() => undefined);
        release();
      }
    },
    async close() {
      closed = true;
      const b = browser;
      browser = null;
      if (b) await (await b.catch(() => null))?.close();
    },
  };
}

interface PageGlobals {
  cboardReady?: boolean;
  cboardRender?: (input: {
    elements: unknown[];
    files: SnapshotFile[];
    padding: number;
    background: string;
  }) => Promise<SnapshotResult>;
}
