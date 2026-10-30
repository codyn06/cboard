import type { PointerKind } from "@cboard/ink";

/**
 * Shared capture fixtures: identical synthetic input for every framework prototype.
 * Coordinates are relative to the capture element's top-left corner. Synthetic events
 * exercise the code path, not hardware pen fidelity.
 */
export interface FixtureSample {
  x: number;
  y: number;
  pressure: number;
  tiltX?: number;
  tiltY?: number;
}

export interface FixtureEvent {
  type: "pointerdown" | "pointermove" | "pointerup" | "pointercancel";
  sample: FixtureSample;
  coalesced: FixtureSample[];
  predicted: FixtureSample[];
}

export interface InkFixture {
  name: string;
  pointerType: PointerKind;
  pointerId: number;
  events: FixtureEvent[];
  expected: {
    endState: "completed" | "interrupted";
    confirmedPoints: number;
    pressureReported: boolean;
    /** Protected classes (letters, digits, faces) must never be auto-cleaned (T3). */
    protectedClass: boolean;
  };
}

type Path = (u: number) => { x: number; y: number };

interface Options {
  name: string;
  pointerType: PointerKind;
  pointerId: number;
  path: Path;
  moves: number;
  perMove: number;
  pressure: (u: number) => number;
  tilt?: { tiltX: number; tiltY: number };
  cancel?: boolean;
  protectedClass?: boolean;
  /** The pointerup lands this far from the last move: its own position must be stored. */
  finalUpOffset?: { dx: number; dy: number };
}

const round = (n: number): number => Math.round(n * 100) / 100;

function build(o: Options): InkFixture {
  const total = o.moves * o.perMove;
  const sample = (u: number): FixtureSample => {
    const { x, y } = o.path(Math.min(u, 1));
    return { x: round(x), y: round(y), pressure: round(o.pressure(u)), ...o.tilt };
  };
  const events: FixtureEvent[] = [
    { type: "pointerdown", sample: sample(0), coalesced: [], predicted: [] },
  ];
  for (let m = 0; m < o.moves; m++) {
    const coalesced = Array.from({ length: o.perMove }, (_, j) =>
      sample((m * o.perMove + j + 1) / total),
    );
    const last = coalesced.at(-1) ?? sample(0);
    const ahead = (k: number) => sample((m * o.perMove + o.perMove + k) / total);
    events.push({ type: "pointermove", sample: last, coalesced, predicted: [ahead(1), ahead(2)] });
  }
  const last = events.at(-1)?.sample ?? sample(1);
  const end = o.finalUpOffset
    ? { ...last, x: round(last.x + o.finalUpOffset.dx), y: round(last.y + o.finalUpOffset.dy) }
    : last;
  events.push({
    type: o.cancel ? "pointercancel" : "pointerup",
    sample: end,
    coalesced: [],
    predicted: [],
  });
  const pressures = confirmedSamples({ events }).map((c) => c.pressure);
  return {
    name: o.name,
    pointerType: o.pointerType,
    pointerId: o.pointerId,
    events,
    expected: {
      endState: o.cancel ? "interrupted" : "completed",
      confirmedPoints: 1 + total + (o.finalUpOffset ? 1 : 0),
      pressureReported: o.pointerType !== "mouse" && pressures.some((p) => p !== 0.5),
      protectedClass: o.protectedClass ?? false,
    },
  };
}

function rectanglePath(x: number, y: number, w: number, h: number): Path {
  const perimeter = 2 * (w + h);
  return (u) => {
    let d = u * perimeter;
    if (d <= w) return { x: x + d, y };
    d -= w;
    if (d <= h) return { x: x + w, y: y + d };
    d -= h;
    if (d <= w) return { x: x + w - d, y: y + h };
    d -= w;
    return { x, y: y + h - d };
  };
}

export const FIXTURES: readonly InkFixture[] = [
  build({
    name: "rectangle-pen",
    pointerType: "pen",
    pointerId: 11,
    path: rectanglePath(120, 100, 300, 200),
    moves: 40,
    perMove: 3,
    pressure: (u) => 0.35 + 0.4 * Math.sin(u * Math.PI),
    tilt: { tiltX: 20, tiltY: -10 },
  }),
  build({
    name: "letter-O-pen",
    pointerType: "pen",
    pointerId: 12,
    path: (u) => ({
      x: 620 + 60 * Math.cos(u * 2 * Math.PI),
      y: 200 + 70 * Math.sin(u * 2 * Math.PI),
    }),
    moves: 30,
    perMove: 3,
    pressure: (u) => 0.5 + 0.2 * Math.cos(u * 6),
    tilt: { tiltX: 15, tiltY: 5 },
    protectedClass: true,
  }),
  build({
    name: "mouse-line",
    pointerType: "mouse",
    pointerId: 1,
    path: (u) => ({ x: 100 + 400 * u, y: 420 + 40 * u }),
    moves: 20,
    perMove: 1,
    pressure: () => 0.5,
  }),
  build({
    name: "touch-cancelled",
    pointerType: "touch",
    pointerId: 21,
    path: (u) => ({ x: 560 + 150 * u, y: 380 + 100 * Math.sin(u * Math.PI) }),
    moves: 15,
    perMove: 2,
    pressure: () => 0.5,
    cancel: true,
  }),
];

/** Not in FIXTURES (the shared contract loops over those); used by the input contract. */
export const FINAL_UP_FIXTURE: InkFixture = build({
  name: "pen-final-up",
  pointerType: "pen",
  pointerId: 13,
  path: (u) => ({ x: 200 + 200 * u, y: 520 }),
  moves: 10,
  perMove: 2,
  pressure: (u) => 0.3 + 0.3 * u,
  tilt: { tiltX: 10, tiltY: 10 },
  finalUpOffset: { dx: 37, dy: -11 },
});

/**
 * The samples a correct capture stores, in order: the pointerdown point, every coalesced
 * move sample, and the pointerup point when it differs from the last move.
 */
export function confirmedSamples(f: Pick<InkFixture, "events">): FixtureSample[] {
  const out: FixtureSample[] = [];
  for (const e of f.events) {
    if (e.type === "pointerdown") out.push(e.sample);
    else if (e.type === "pointermove") out.push(...e.coalesced);
    else if (e.type === "pointerup") {
      const prev = out.at(-1);
      if (!prev || prev.x !== e.sample.x || prev.y !== e.sample.y) out.push(e.sample);
    }
  }
  return out;
}

export function fixture(name: string): InkFixture {
  const found = [...FIXTURES, FINAL_UP_FIXTURE].find((f) => f.name === name);
  if (!found) throw new Error(`no fixture ${name}`);
  return found;
}

export interface ReplayOptions {
  /** Dispatch only the first n events, as if the tab died mid-stroke. */
  stopAfter?: number;
  /** Delay between dispatched events, roughly one frame. */
  delayMs?: number;
}

/**
 * Dispatches a fixture as real DOM PointerEvents (with coalesced and predicted lists) on
 * the capture element, so replay runs through the same listeners as a pen.
 */
export async function replayFixture(
  target: HTMLElement,
  f: InkFixture,
  options: ReplayOptions = {},
): Promise<void> {
  const rect = target.getBoundingClientRect();
  const make = (type: string, s: FixtureSample, extra: PointerEventInit = {}): PointerEvent =>
    new PointerEvent(type, {
      pointerId: f.pointerId,
      pointerType: f.pointerType,
      isPrimary: true,
      bubbles: true,
      cancelable: true,
      clientX: rect.left + s.x,
      clientY: rect.top + s.y,
      pressure: s.pressure,
      tiltX: s.tiltX ?? 0,
      tiltY: s.tiltY ?? 0,
      ...extra,
    });
  const events = f.events.slice(0, options.stopAfter ?? f.events.length);
  for (const e of events) {
    const down = e.type === "pointerdown" || e.type === "pointermove";
    target.dispatchEvent(
      make(e.type, e.sample, {
        button: e.type === "pointermove" ? -1 : 0,
        buttons: down ? 1 : 0,
        coalescedEvents: e.coalesced.map((c) => make("pointermove", c, { buttons: 1 })),
        predictedEvents: e.predicted.map((p) => make("pointermove", p, { buttons: 1 })),
      }),
    );
    await new Promise((resolve) => setTimeout(resolve, options.delayMs ?? 16));
  }
}
