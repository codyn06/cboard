import type { CanonicalRef, RecordKind } from "@cboard/contracts";
import type { FaultPlan, FaultyChunkStore } from "./faults.js";
import { measureCameraFrames, type Camera, type FrameStats } from "./perf.js";
import type { PenTestExport, PenTestLog } from "./pentest.js";
import type { RecorderLimits } from "./recorder.js";
import type { StubResolver } from "./refs.js";
import type { ChunkStore } from "./store.js";
import { generateWorkload, seedStrokes, type Scenario, type Workload } from "./workload.js";

/** Small budget for fault tests (`?test=1&fast=1`): exhausts in well under a second. */
export const FAST_TEST_LIMITS: RecorderLimits = {
  softPoints: 40_000,
  hardPoints: 50_000,
  maxAttempts: 3,
  baseDelayMs: 20,
  maxDelayMs: 40,
};

/** URL switches. Apps pass `import.meta.env.DEV`: test hooks never exist in production builds. */
export interface PrototypeFlags {
  test: boolean;
  fast: boolean;
  pentest: boolean;
}

export function prototypeFlags(dev: boolean, search = location.search): PrototypeFlags {
  const p = new URLSearchParams(search);
  return { test: dev && p.has("test"), fast: dev && p.has("fast"), pentest: p.has("pentest") };
}

/** What each prototype implements for the shared contracts (seeding, camera, cards). */
export interface AppTestHooks {
  /** Adds the workload's non-ink objects (frames, cards, text, connectors) to the board. */
  seedObjects(workload: Workload): Promise<void>;
  /** Non-ink board objects currently in the scene. */
  objectCount(): number;
  camera(): Camera;
  setCamera(camera: Camera): void;
  /** Adds a reference-backed card; returns its board id. */
  addCard(ref: CanonicalRef, at: { x: number; y: number }): string;
  /** What the card shows, read from the rendered output (DOM or framework element). */
  cardDisplay(cardId: string): { title: string; revision: number | null } | null;
  /** Board-local fields stored for the card: must hold the ref only, never copied content. */
  cardRecord(cardId: string): unknown;
}

/** `window.__inkTest`, dev builds with `?test=1` only. */
export interface InkTestHook {
  faults: FaultPlan;
  injected(): readonly string[];
  seed(scenario: Scenario): Promise<{ strokes: number; objects: number; total: number }>;
  objectCount(): number;
  camera(): Camera;
  setCamera(camera: Camera): void;
  measureFrames(): Promise<FrameStats>;
  penLog(): PenTestExport;
  defineObject(kind: RecordKind, id: string, title: string): void;
  reviseObject(id: string, title: string): number;
  addCard(ref: CanonicalRef, at: { x: number; y: number }): string;
  cardDisplay(cardId: string): { title: string; revision: number | null } | null;
  cardRecord(cardId: string): unknown;
}

declare global {
  interface Window {
    __inkTest?: InkTestHook;
  }
}

export interface TestHookParts {
  faulty: FaultyChunkStore;
  /** The store seeding writes to (the same one the session reads). */
  store: ChunkStore;
  refresh(): Promise<void>;
  penLog: PenTestLog;
  resolver: StubResolver;
  app: AppTestHooks;
}

export function installTestHook(parts: TestHookParts): InkTestHook {
  const { app } = parts;
  const hook: InkTestHook = {
    faults: parts.faulty.plan,
    injected: () => parts.faulty.injected,
    seed: async (scenario) => {
      const workload = generateWorkload(scenario);
      await seedStrokes(parts.store, workload);
      await app.seedObjects(workload);
      await parts.refresh();
      return {
        strokes: workload.strokes.length,
        objects: app.objectCount(),
        total: workload.strokes.length + app.objectCount(),
      };
    },
    objectCount: () => app.objectCount(),
    camera: () => app.camera(),
    setCamera: (c) => {
      app.setCamera(c);
    },
    measureFrames: () =>
      measureCameraFrames((c) => {
        app.setCamera(c);
      }),
    penLog: () => parts.penLog.export(),
    defineObject: (kind, id, title) => {
      parts.resolver.define(kind, id, title);
    },
    reviseObject: (id, title) => parts.resolver.revise(id, title),
    addCard: (ref, at) => app.addCard(ref, at),
    cardDisplay: (id) => app.cardDisplay(id),
    cardRecord: (id) => app.cardRecord(id),
  };
  window.__inkTest = hook;
  return hook;
}
