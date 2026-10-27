import {
  CleanupSession,
  FIXTURES,
  FLUSH_INTERVAL_MS,
  MemoryChunkStore,
  StrokeRecorder,
  StrokeSealedError,
  chunkDigest,
  fitRectangle,
  type InkFixture,
  type InkPoint,
} from "@cboard/ink-core";
import { chunkDigest as serviceDigest } from "@cboard/operation-service";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

/** Feeds a fixture through the recorder exactly as PointerCapture would (no DOM). */
function feed(recorder: StrokeRecorder, f: InkFixture, stopAfter = f.events.length): void {
  let t = 0;
  const point = (s: { x: number; y: number; pressure: number }): InkPoint => ({
    x: s.x,
    y: s.y,
    t: t++,
    pressure: s.pressure,
  });
  for (const e of f.events.slice(0, stopAfter)) {
    if (e.type === "pointerdown") {
      recorder.begin(f.pointerType);
      recorder.points([point(e.sample)]);
    } else if (e.type === "pointermove") {
      recorder.points(e.coalesced.map(point));
      // Predicted samples are tagged t = -1 so any leak into the store is detectable.
      recorder.predicted(e.predicted.map((s) => ({ x: s.x, y: s.y, t: -1, pressure: s.pressure })));
      vi.advanceTimersByTime(16);
    } else {
      recorder.predicted([]);
      recorder.end(e.type === "pointerup" ? "completed" : "interrupted");
    }
  }
}

const errors: unknown[] = [];
const events = {
  error: (e: unknown) => {
    errors.push(e);
  },
};

beforeEach(() => {
  vi.useFakeTimers();
  errors.length = 0;
});
afterEach(() => {
  vi.useRealTimers();
});

describe("ink-core capture persistence (INV-2, WB-02, WB-03)", () => {
  it("digest_matches_service: browser chunk digest equals the service's chunkDigest", async () => {
    for (const f of FIXTURES) {
      const points: InkPoint[] = f.events.flatMap((e) =>
        e.coalesced.map((s, i) => ({ x: s.x, y: s.y, t: i, pressure: s.pressure, tilt_x: 3 })),
      );
      expect(await chunkDigest(points)).toBe(serviceDigest(points));
    }
  });

  it("predicted points never reach the store; confirmed points are stored raw and complete", async () => {
    for (const f of FIXTURES) {
      const store = new MemoryChunkStore();
      const predicted: InkPoint[] = [];
      const recorder = new StrokeRecorder(store, {
        ...events,
        predicted: (p) => predicted.push(...p),
      });
      feed(recorder, f);
      await vi.runAllTimersAsync();
      await recorder.idle();
      const [stroke] = await store.strokes();
      expect(stroke?.head.end_state).toBe(f.expected.endState);
      expect(stroke?.head.pressure_reported).toBe(f.expected.pressureReported);
      expect(stroke?.points).toHaveLength(f.expected.confirmedPoints);
      expect(predicted.length).toBeGreaterThan(0);
      expect(predicted.every((p) => p.t === -1)).toBe(true);
      expect(stroke?.points.some((p) => p.t === -1)).toBe(false);
      // Raw pressure, including constant 0.5, is kept as captured (Q6).
      const raw = f.events.flatMap((e) =>
        e.type === "pointerdown" ? [e.sample.pressure] : e.coalesced.map((c) => c.pressure),
      );
      expect(stroke?.points.map((p) => p.pressure)).toEqual(raw);
      expect(errors).toEqual([]);
    }
  });

  it("flushes chunks on a period under the 100 ms bound with contiguous indexes", async () => {
    const store = new MemoryChunkStore();
    const recorder = new StrokeRecorder(store, events, "board", () => Date.now());
    const rect = FIXTURES[0] as InkFixture;
    feed(recorder, rect);
    await vi.runAllTimersAsync();
    await recorder.idle();
    expect(FLUSH_INTERVAL_MS).toBeLessThan(100);
    expect(recorder.flushes.length).toBeGreaterThan(5);
    expect(recorder.flushes.map((f) => f.index)).toEqual(recorder.flushes.map((_, i) => i));
    for (const f of recorder.flushes)
      // Commit latency is measured in the browser; here the buffer must be cut on schedule.
      expect(f.cut_at - f.captured_at).toBeLessThanOrEqual(FLUSH_INTERVAL_MS);
  });

  it("crash recovery seals an open stroke interrupted without changing its points", async () => {
    const store = new MemoryChunkStore();
    const recorder = new StrokeRecorder(store, events);
    const rect = FIXTURES[0] as InkFixture;
    feed(recorder, rect, 20);
    await vi.advanceTimersByTimeAsync(FLUSH_INTERVAL_MS);
    await recorder.idle();
    const [before] = await store.strokes();
    expect(before?.head.end_state).toBe("open");
    // The tab "dies" here: a fresh session recovers from the same store.
    expect(await store.recover()).toEqual([before?.head.stroke_id]);
    const [after] = await store.strokes();
    expect(after?.head.end_state).toBe("interrupted");
    expect(after?.points).toEqual(before?.points);
    const id = after?.head.stroke_id ?? "";
    const late = {
      stroke_id: id,
      index: after?.head.chunk_count ?? 0,
      id: "late",
      points: [],
      digest: "",
    };
    await expect(
      store.append({ stroke_id: id, pointer_type: "pen", coordinate_space: "board" }, late, null),
    ).rejects.toBeInstanceOf(StrokeSealedError);
  });

  it("stored chunks are frozen copies: mutating a returned chunk throws", async () => {
    const store = new MemoryChunkStore();
    const recorder = new StrokeRecorder(store, events);
    feed(recorder, FIXTURES[2] as InkFixture);
    await vi.runAllTimersAsync();
    await recorder.idle();
    const [stroke] = await store.strokes();
    const [chunk] = await store.chunks(stroke?.head.stroke_id ?? "");
    expect(() => {
      (chunk?.points[0] as InkPoint).x = 999;
    }).toThrow(TypeError);
  });
});

describe("ink-core cleanup layers (WB-06, WB-07, T2, T3)", () => {
  async function stored(f: InkFixture) {
    const store = new MemoryChunkStore();
    const recorder = new StrokeRecorder(store, events);
    feed(recorder, f);
    await vi.runAllTimersAsync();
    await recorder.idle();
    const [stroke] = await store.strokes();
    if (!stroke) throw new Error("no stroke");
    return stroke;
  }

  it("T2: cleanup is explicit and undoable; Show original restores identical points", async () => {
    const stroke = await stored(FIXTURES[0] as InkFixture);
    const id = stroke.head.stroke_id;
    const digest = await chunkDigest(stroke.points);
    const session = new CleanupSession();

    expect(session.recognize(id, stroke.points).score).toBeGreaterThan(0.5);
    expect(session.of(id).active).toBe("original");

    expect(session.apply(id, stroke.points)).toEqual(fitRectangle(stroke.points));
    expect(session.of(id).active).toBe("fitted");
    session.showOriginal(id);
    expect(session.of(id).active).toBe("original");
    expect(session.undo()).toBe(id);
    expect(session.of(id).active).toBe("fitted");
    expect(session.undo()).toBe(id);
    expect(session.of(id)).toMatchObject({ active: "original", fitted: null });
    expect(await chunkDigest(stroke.points)).toBe(digest);
  });

  it("T3: a handwritten O is never cleaned up without an explicit command", async () => {
    const o = FIXTURES.find((f) => f.expected.protectedClass) as InkFixture;
    const stroke = await stored(o);
    const session = new CleanupSession();
    session.recognize(stroke.head.stroke_id, stroke.points);
    expect(session.of(stroke.head.stroke_id).active).toBe("original");
    expect(session.of(stroke.head.stroke_id).fitted).toBeNull();
  });
});
