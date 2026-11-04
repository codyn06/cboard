import { afterAll, expect, it } from "vitest";
import {
  createSnapshotRenderer,
  SnapshotError,
  type SnapshotRenderer,
} from "../../packages/board-snapshot/src/index.js";

const renderer: SnapshotRenderer = createSnapshotRenderer({ timeoutMs: 20_000 });
afterAll(() => renderer.close());

/** Element groups drawn directly under the root <svg>, one per Excalidraw element. */
function topLevelGroups(svg: string): number {
  let depth = 0;
  let groups = 0;
  for (const [, close, name, selfClosing] of svg.matchAll(/<(\/?)([a-zA-Z]+)[^>]*?(\/?)>/g)) {
    if (close) depth--;
    else {
      if (name === "g" && depth === 1) groups++;
      if (!selfClosing) depth++;
    }
  }
  return groups;
}

const seeded = [
  { id: "r1", type: "rectangle", x: 0, y: 0, width: 120, height: 60 },
  { id: "e1", type: "ellipse", x: 200, y: 0, width: 80, height: 80 },
  { id: "d1", type: "diamond", x: 0, y: 120, width: 90, height: 90 },
  {
    id: "a1",
    type: "arrow",
    x: 120,
    y: 30,
    width: 80,
    height: 10,
    points: [
      [0, 0],
      [80, 10],
    ],
  },
  {
    id: "t1",
    type: "text",
    x: 200,
    y: 140,
    width: 120,
    height: 25,
    text: "seeded board",
    originalText: "seeded board",
    fontSize: 20,
    fontFamily: 5,
  },
  { id: "gone", type: "rectangle", x: 500, y: 500, width: 10, height: 10, isDeleted: true },
];

it("renders a seeded board as SVG with one drawn group per live element", async () => {
  const out = await renderer.renderSvg({ elements: seeded });
  expect(out.svg.startsWith("<svg")).toBe(true);
  expect(out.element_count).toBe(5);
  expect(topLevelGroups(out.svg)).toBe(5);
  expect(out.svg).toContain("seeded board");
  expect(out.width).toBeGreaterThan(300);
  // Fonts come from the bundled page, never a CDN.
  expect(out.svg).toContain("url(data:font/woff2;base64,");
  expect(out.svg.replaceAll('xmlns="http://www.w3.org/2000/svg"', "")).not.toMatch(/https?:/);
});

it("draws nothing for an empty board", async () => {
  const out = await renderer.renderSvg({ elements: [] });
  expect(out.element_count).toBe(0);
  expect(topLevelGroups(out.svg)).toBe(0);
});

it("strips outbound links and script from the exported SVG", async () => {
  const out = await renderer.renderSvg({
    elements: [
      {
        id: "l1",
        type: "rectangle",
        x: 0,
        y: 0,
        width: 50,
        height: 50,
        link: "javascript:alert(1)",
      },
      {
        id: "l2",
        type: "rectangle",
        x: 80,
        y: 0,
        width: 50,
        height: 50,
        link: "https://example.com/x",
      },
      {
        id: "t2",
        type: "text",
        x: 0,
        y: 80,
        width: 200,
        height: 25,
        text: "<script>alert(1)</script>",
        originalText: "<script>alert(1)</script>",
        fontSize: 20,
        fontFamily: 5,
      },
    ],
  });
  expect(out.element_count).toBe(3);
  expect(out.svg).not.toMatch(/<a[\s>]/);
  expect(out.svg).not.toMatch(/<script/i);
  expect(out.svg).not.toContain("javascript:");
  expect(out.svg).not.toContain("example.com");
  // Text stays as escaped data.
  expect(out.svg).toContain("&lt;script&gt;");
});

it("times out cleanly and the renderer keeps working afterwards", async () => {
  const hasty = createSnapshotRenderer({ timeoutMs: 1 });
  try {
    await expect(hasty.renderSvg({ elements: seeded })).rejects.toMatchObject({
      code: "SNAPSHOT_TIMEOUT",
    });
  } finally {
    await hasty.close();
  }
  expect((await renderer.renderSvg({ elements: seeded })).element_count).toBe(5);
});

it("reports SNAPSHOT_UNAVAILABLE when Chromium or the built page is missing", async () => {
  const noBrowser = createSnapshotRenderer({ executablePath: "C:/missing/chromium.exe" });
  const noPage = createSnapshotRenderer({ pageDir: "C:/missing/page" });
  try {
    for (const r of [noBrowser, noPage]) {
      const error: unknown = await r.renderSvg({ elements: seeded }).catch((e: unknown) => e);
      expect(error).toBeInstanceOf(SnapshotError);
      expect(error).toMatchObject({ code: "SNAPSHOT_UNAVAILABLE" });
    }
  } finally {
    await noBrowser.close();
    await noPage.close();
  }
});

it("refuses renders beyond the queue instead of piling up browsers", async () => {
  const small = createSnapshotRenderer({ maxConcurrent: 1, maxQueued: 0 });
  try {
    const first = small.renderSvg({ elements: seeded });
    first.catch(() => undefined);
    await expect(small.renderSvg({ elements: seeded })).rejects.toMatchObject({
      code: "SNAPSHOT_BUSY",
    });
    expect((await first).element_count).toBe(5);
  } finally {
    await small.close();
  }
});
