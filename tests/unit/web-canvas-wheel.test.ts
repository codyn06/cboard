import { describe, expect, it } from "vitest";

type Gesture = { intent: "zoom" | "pan"; at: number };
type WheelLike = {
  deltaX: number;
  deltaY: number;
  deltaMode: number;
  ctrlKey: boolean;
  metaKey: boolean;
};
type Nav = {
  classifyWheel: (e: WheelLike, g: Gesture, now: number) => "zoom" | "pan";
  wheelNavigator: (
    accepts: (e: WheelEvent) => boolean,
    apply: (step: { zoom: number }) => void,
    raf: (cb: () => void) => number,
  ) => { onWheel: (e: WheelEvent) => void };
};
// Loaded by path: the tests project does not compile the web app's JSX.
const { classifyWheel, wheelNavigator } = (await import(
  /* @vite-ignore */ new URL("../../apps/web/src/shell/CanvasNav.tsx", import.meta.url).href
)) as Nav;
type WheelGesture = Gesture;

const ev = (o: Partial<WheelLike> = {}) => ({
  deltaX: 0,
  deltaY: 100,
  deltaMode: 0,
  ctrlKey: false,
  metaKey: false,
  ...o,
});
const fresh = (): WheelGesture => ({ intent: "zoom", at: -Infinity });

describe("classifyWheel", () => {
  it("whole-number mouse notch zooms", () => {
    expect(classifyWheel(ev({ deltaY: 100 }), fresh(), 1000)).toBe("zoom");
  });
  it("line and page mode zoom, even with deltaX", () => {
    expect(classifyWheel(ev({ deltaMode: 1, deltaY: 3 }), fresh(), 1000)).toBe("zoom");
    expect(classifyWheel(ev({ deltaMode: 2, deltaX: 1 }), fresh(), 1000)).toBe("zoom");
  });
  it("ctrl or meta (pinch) zooms", () => {
    expect(classifyWheel(ev({ ctrlKey: true, deltaY: 2.5, deltaX: 3 }), fresh(), 1000)).toBe(
      "zoom",
    );
    expect(classifyWheel(ev({ metaKey: true }), fresh(), 1000)).toBe("zoom");
  });
  it("pixel deltaX pans", () => {
    expect(classifyWheel(ev({ deltaX: 4, deltaY: 6 }), fresh(), 1000)).toBe("pan");
  });
  it("fractional deltaY pans", () => {
    expect(classifyWheel(ev({ deltaY: 7.5 }), fresh(), 1000)).toBe("pan");
  });
  it("a small whole-pixel vertical step (Windows touchpad swipe) pans", () => {
    expect(classifyWheel(ev({ deltaY: 4 }), fresh(), 1000)).toBe("pan");
    expect(classifyWheel(ev({ deltaY: -49 }), fresh(), 1000)).toBe("pan");
    expect(classifyWheel(ev({ deltaY: -120 }), fresh(), 1000)).toBe("zoom");
  });
  it("a gesture keeps its mode until 150 ms of quiet", () => {
    const g = fresh();
    expect(classifyWheel(ev({ deltaX: 2, deltaY: 5 }), g, 1000)).toBe("pan");
    // A whole-number step mid-swipe does not flip to zoom.
    expect(classifyWheel(ev({ deltaY: 4 }), g, 1100)).toBe("pan");
    expect(classifyWheel(ev({ deltaY: 4 }), g, 1240)).toBe("pan");
    // Quiet for 150 ms: a notch zooms again.
    expect(classifyWheel(ev({ deltaY: 100 }), g, 1390)).toBe("zoom");
    expect(classifyWheel(ev({ deltaX: 3 }), g, 1400)).toBe("zoom");
  });
  it("a zoom gesture does not flip to pan mid-gesture", () => {
    const g = fresh();
    expect(classifyWheel(ev({ deltaY: 100 }), g, 1000)).toBe("zoom");
    expect(classifyWheel(ev({ deltaY: 100, deltaX: 1 }), g, 1050)).toBe("zoom");
  });
});

describe("wheelNavigator", () => {
  it("batches events into one apply per frame", () => {
    const frames: (() => void)[] = [];
    const steps: unknown[] = [];
    const nav = wheelNavigator(
      () => true,
      (s) => steps.push(s),
      (cb) => frames.push(cb),
    );
    const wheel = (o: Record<string, number>) =>
      ({
        deltaX: 0,
        deltaY: 100,
        deltaMode: 0,
        ctrlKey: false,
        metaKey: false,
        clientX: 10,
        clientY: 20,
        timeStamp: 1000,
        preventDefault() {},
        stopPropagation() {},
        ...o,
      }) as unknown as WheelEvent;
    nav.onWheel(wheel({ deltaY: -10, ctrlKey: 1 }));
    nav.onWheel(wheel({ deltaY: -10, ctrlKey: 1 }));
    expect(frames).toHaveLength(1);
    frames[0]?.();
    expect(steps).toHaveLength(1);
    expect((steps[0] as { zoom: number }).zoom).toBeCloseTo(Math.exp(0.2), 5);
  });
});
