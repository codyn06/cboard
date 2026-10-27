import {
  ChunkConflictError,
  CleanupSession,
  FIXTURES,
  FLUSH_INTERVAL_MS,
  FaultyChunkStore,
  MemoryChunkStore,
  SaveFailedError,
  StrokeRecorder,
  StrokeSealedError,
  TerminalConflictError,
  chunkDigest,
  confirmedSamples,
  fitRectangle,
  type InkFixture,
  type InkPoint,
  type StoredChunk,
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

/**
 * Advances fake time until the recorder is saved or failed. Digests use real async crypto,
 * so runAllTimersAsync can return before a retry timer is even scheduled.
 */
async function settle(recorder: StrokeRecorder): Promise<void> {
  for (let i = 0; i < 1000; i++) {
    const { state } = recorder.status();
    if (state === "saved" || state === "failed") return;
    await vi.advanceTimersByTimeAsync(20);
  }
  throw new Error("recorder did not settle");
}

describe("ink-core persistence retry contract (correction 2, INV-2, WB-02)", () => {
  const limits = {
    softPoints: 40,
    hardPoints: 50,
    maxAttempts: 3,
    baseDelayMs: 10,
    maxDelayMs: 40,
  };
  const pen = { stroke_id: "s1", pointer_type: "pen" as const, coordinate_space: "board" };
  const pts = (n: number, from = 0): InkPoint[] =>
    Array.from({ length: n }, (_, i) => ({ x: from + i, y: 0, t: from + i, pressure: 0.3 }));
  async function chunk(index: number, points: InkPoint[], id = `c${String(index)}`) {
    return { stroke_id: pen.stroke_id, index, id, points, digest: await chunkDigest(points) };
  }
  const mouse = FIXTURES[2] as InkFixture;

  it("identical retry of a landed append is idempotent; a sealing retry still seals", async () => {
    const store = new MemoryChunkStore();
    const c0 = await chunk(0, pts(3));
    await store.append(pen, c0, null);
    await store.append(pen, c0, null);
    expect(await store.chunks("s1")).toHaveLength(1);
    // The chunk landed but the seal did not: retrying with the terminal must seal (2c).
    await store.append(pen, c0, "completed");
    expect((await store.stroke("s1"))?.head.end_state).toBe("completed");
    // Identical retries after sealing succeed without writing.
    await store.append(pen, c0, "completed");
    await store.seal("s1", "completed");
    expect(await store.chunks("s1")).toHaveLength(1);
  });

  it("conflicting retries are refused and never overwrite stored ink", async () => {
    const store = new MemoryChunkStore();
    const c0 = await chunk(0, pts(3));
    await store.append(pen, c0, "completed");
    await expect(store.append(pen, c0, "interrupted")).rejects.toBeInstanceOf(
      TerminalConflictError,
    );
    await expect(store.seal("s1", "abandoned")).rejects.toBeInstanceOf(TerminalConflictError);
    await expect(store.append(pen, await chunk(0, pts(4)), null)).rejects.toBeInstanceOf(
      ChunkConflictError,
    );
    await expect(store.append({ ...pen, pointer_type: "touch" }, c0, null)).rejects.toBeInstanceOf(
      ChunkConflictError,
    );
    expect((await store.stroke("s1"))?.points).toEqual(c0.points);
  });

  it("a failed append is retried with the identical chunk until it lands", async () => {
    const inner = new MemoryChunkStore();
    const store = new FaultyChunkStore(inner);
    const seen: StoredChunk[] = [];
    const append = store.append.bind(store);
    store.append = (s, c, t) => {
      seen.push(c);
      return append(s, c, t);
    };
    store.plan.failAppends = 2;
    const recorder = new StrokeRecorder(store, events, "board", () => Date.now(), limits);
    feed(recorder, mouse);
    await settle(recorder);
    const [stroke] = await inner.strokes();
    expect(stroke?.head.end_state).toBe("completed");
    expect(stroke?.points.map((p) => p.x)).toEqual(confirmedSamples(mouse).map((s) => s.x));
    expect(store.injected).toEqual(["append 0", "append 0"]);
    expect(recorder.flushes[0]?.attempts).toBe(3);
    // Every attempt at chunk 0 carried the same id, digest and points.
    const attempts = seen.filter((c) => c.index === 0);
    expect(attempts).toHaveLength(3);
    expect(new Set(attempts.map((c) => `${c.id}|${c.digest}`)).size).toBe(1);
    expect(attempts[2]?.points).toEqual(attempts[0]?.points);
    expect(errors).toEqual([]);
  });

  it("ambiguous completion: retrying a landed chunk is a no-op and nothing is duplicated", async () => {
    const inner = new MemoryChunkStore();
    const store = new FaultyChunkStore(inner);
    store.plan.ambiguousAppends = 1;
    const recorder = new StrokeRecorder(store, events, "board", () => Date.now(), limits);
    feed(recorder, mouse);
    await settle(recorder);
    const [stroke] = await inner.strokes();
    expect(stroke?.points).toHaveLength(mouse.expected.confirmedPoints);
    const chunks = await inner.chunks(stroke?.head.stroke_id ?? "");
    expect(chunks.map((c) => c.index)).toEqual(chunks.map((_, i) => i));
    expect(stroke?.head.end_state).toBe("completed");
    expect(errors).toEqual([]);
  });

  it("a failed seal is retried and the stroke ends sealed as intended", async () => {
    const inner = new MemoryChunkStore();
    const store = new FaultyChunkStore(inner);
    const recorder = new StrokeRecorder(store, events, "board", () => Date.now(), limits);
    recorder.begin("pen");
    recorder.points(pts(3));
    await vi.advanceTimersByTimeAsync(FLUSH_INTERVAL_MS);
    await recorder.idle();
    store.plan.failSeals = 1;
    recorder.end("completed");
    await settle(recorder);
    expect((await inner.strokes())[0]?.head.end_state).toBe("completed");
    expect(store.injected).toEqual(["seal completed"]);
  });

  it("the retry budget is finite: failed, ink kept for export, explicit Retry saves it", async () => {
    const inner = new MemoryChunkStore();
    const store = new FaultyChunkStore(inner);
    store.plan.failAppends = 100;
    const recorder = new StrokeRecorder(store, events, "board", () => Date.now(), limits);
    feed(recorder, mouse);
    await settle(recorder);
    expect(recorder.status().state).toBe("failed");
    expect(store.injected).toHaveLength(limits.maxAttempts);
    expect(errors.some((e) => e instanceof SaveFailedError)).toBe(true);
    // No further automatic attempts, however long we wait.
    await vi.advanceTimersByTimeAsync(60_000);
    expect(store.injected).toHaveLength(limits.maxAttempts);
    const unsaved = recorder.unsaved();
    expect(unsaved[0]?.chunks.flatMap((c) => c.points)).toHaveLength(
      mouse.expected.confirmedPoints,
    );
    expect(unsaved[0]?.terminal).toBe("completed");
    store.plan.failAppends = 0;
    recorder.retry();
    await settle(recorder);
    expect(recorder.status()).toMatchObject({ state: "saved", unsavedPoints: 0 });
    expect((await inner.strokes())[0]?.points).toHaveLength(mouse.expected.confirmedPoints);
  });

  it("backpressure interrupts the active stroke before the point budget is exceeded", async () => {
    const inner = new MemoryChunkStore();
    const store = new FaultyChunkStore(inner);
    store.plan.failAppends = 100;
    const recorder = new StrokeRecorder(store, events, "board", () => Date.now(), limits);
    expect(recorder.begin("pen")).toBe(true);
    expect(recorder.points(pts(30))).toBe("ok");
    expect(recorder.points(pts(30, 30))).toBe("interrupted");
    // Accepted exactly up to the hard limit, never past it; nothing accepted is dropped.
    expect(recorder.status()).toMatchObject({ unsavedPoints: 50, capturePaused: true });
    expect(recorder.begin("pen")).toBe(false);
    store.plan.failAppends = 0;
    recorder.retry();
    await settle(recorder);
    const [stroke] = await inner.strokes();
    expect(stroke?.head.end_state).toBe("interrupted");
    expect(stroke?.points.map((p) => p.x)).toEqual(pts(50).map((p) => p.x));
    expect(recorder.status().capturePaused).toBe(false);
    expect(recorder.begin("pen")).toBe(true);
  });

  it("recovery while another stroke is pending leaves that stroke to complete normally", async () => {
    const store = new MemoryChunkStore();
    const old = { ...pen, stroke_id: "old" };
    await store.append(old, { ...(await chunk(0, pts(2))), stroke_id: "old" }, null);
    const recorder = new StrokeRecorder(store, events, "board", () => Date.now(), limits);
    recorder.begin("pen");
    recorder.points(pts(5));
    await vi.advanceTimersByTimeAsync(FLUSH_INTERVAL_MS);
    await recorder.idle();
    const mine = recorder.activeStroke ?? "";
    expect((await store.stroke(mine))?.head.end_state).toBe("open");
    // A reopen-time sweep skips this session's pending strokes (2d).
    expect(await store.recover(recorder.pendingIds())).toEqual(["old"]);
    recorder.points(pts(3, 5));
    recorder.end("completed");
    await settle(recorder);
    expect((await store.stroke(mine))?.head.end_state).toBe("completed");
    expect((await store.stroke(mine))?.points).toHaveLength(8);
    expect(errors).toEqual([]);
  });
});
