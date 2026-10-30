import { chunkDigest } from "@cboard/ink";
import type { ChunkStore } from "@cboard/ink";
import type { InkPoint } from "@cboard/ink";

/**
 * The shared 2,000-object workload (correction 10): the same object mix, stroke point counts
 * and placement for A and B. Deterministic, so both boards hold the same scene.
 */
export type Scenario = "offscreen" | "dense";

export const WORKLOAD_MIX = {
  strokes: 1000,
  pointsPerStroke: 48,
  frames: 200,
  cards: 300,
  texts: 250,
  connectors: 250,
} as const;

export interface Box {
  id: string;
  x: number;
  y: number;
  w: number;
  h: number;
}

export interface Workload {
  scenario: Scenario;
  strokes: { stroke_id: string; points: InkPoint[] }[];
  frames: Box[];
  cards: (Box & { title: string })[];
  texts: (Box & { text: string })[];
  /** Connectors between two cards, by card id. */
  connectors: { id: string; from: string; to: string }[];
  total: number;
}

function rng(seed: number): () => number {
  let s = seed >>> 0;
  return () => {
    s = (s + 0x6d2b79f5) >>> 0;
    let t = s;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

/**
 * `dense`: everything inside the 1280x800 viewport at zoom 1. `offscreen`: 5% inside it,
 * the rest spread over a 40,000 x 40,000 area away from the viewport.
 */
export function generateWorkload(scenario: Scenario, viewport = { w: 1280, h: 800 }): Workload {
  const rand = rng(scenario === "dense" ? 7 : 11);
  const place = (w: number, h: number): { x: number; y: number } => {
    if (scenario === "dense" || rand() < 0.05) {
      return { x: rand() * (viewport.w - w), y: rand() * (viewport.h - h) };
    }
    return { x: 3000 + rand() * 40000, y: 3000 + rand() * 40000 };
  };
  const pad = (n: number) => String(n).padStart(4, "0");
  const strokes = Array.from({ length: WORKLOAD_MIX.strokes }, (_, i) => {
    const { x, y } = place(80, 60);
    const points: InkPoint[] = Array.from({ length: WORKLOAD_MIX.pointsPerStroke }, (_, k) => {
      const u = k / (WORKLOAD_MIX.pointsPerStroke - 1);
      return {
        x: x + 80 * u,
        y: y + 30 + 25 * Math.sin(u * Math.PI * 3 + i),
        t: k * 4,
        pressure: 0.4 + 0.2 * Math.sin(u * Math.PI),
      };
    });
    return { stroke_id: `seed-stroke-${pad(i)}`, points };
  });
  const box = (prefix: string, i: number, w: number, h: number): Box => ({
    id: `${prefix}-${pad(i)}`,
    ...place(w, h),
    w,
    h,
  });
  const frames = Array.from({ length: WORKLOAD_MIX.frames }, (_, i) =>
    box("seed-frame", i, 220, 160),
  );
  const cards = Array.from({ length: WORKLOAD_MIX.cards }, (_, i) => ({
    ...box("seed-card", i, 120, 60),
    title: `Claim ${String(i)}`,
  }));
  const texts = Array.from({ length: WORKLOAD_MIX.texts }, (_, i) => ({
    ...box("seed-text", i, 100, 24),
    text: `note ${String(i)}`,
  }));
  const connectors = Array.from({ length: WORKLOAD_MIX.connectors }, (_, i) => ({
    id: `seed-conn-${pad(i)}`,
    from: cards[i % cards.length]?.id ?? "",
    to: cards[(i * 7 + 3) % cards.length]?.id ?? "",
  }));
  return {
    scenario,
    strokes,
    frames,
    cards,
    texts,
    connectors,
    total: strokes.length + frames.length + cards.length + texts.length + connectors.length,
  };
}

/** Writes the workload's strokes as sealed originals into the prototype-only ink store. */
export async function seedStrokes(store: ChunkStore, workload: Workload): Promise<void> {
  for (const s of workload.strokes) {
    await store.append(
      { stroke_id: s.stroke_id, pointer_type: "pen", coordinate_space: "board" },
      {
        stroke_id: s.stroke_id,
        index: 0,
        id: `${s.stroke_id}-c0`,
        points: s.points,
        digest: await chunkDigest(s.points),
      },
      "completed",
    );
  }
}
