/** Shared measurement helpers: the same camera path and statistics for A and B. */
export interface Camera {
  /** Board point at the viewport's top-left corner. */
  x: number;
  y: number;
  zoom: number;
}

/** Repeated pan/zoom: two 300 px pan circles while zoom oscillates 0.6-1.4. */
export const CAMERA_FRAMES = 240;

export function cameraPath(i: number): Camera {
  const a = (i / CAMERA_FRAMES) * Math.PI * 4;
  return { x: 300 * Math.cos(a) - 300, y: 300 * Math.sin(a), zoom: 1 + 0.4 * Math.sin(a * 1.5) };
}

export interface Stats {
  n: number;
  mean: number;
  p50: number;
  p95: number;
  p99: number;
  max: number;
}

export function stats(values: readonly number[]): Stats {
  const v = [...values].sort((a, b) => a - b);
  const at = (q: number) => v[Math.min(v.length - 1, Math.floor(q * v.length))] ?? NaN;
  const mean = v.reduce((s, x) => s + x, 0) / Math.max(1, v.length);
  return { n: v.length, mean, p50: at(0.5), p95: at(0.95), p99: at(0.99), max: v.at(-1) ?? NaN };
}

export interface FrameStats extends Stats {
  /** Intervals above 25 ms (more than one and a half 60 Hz frames). */
  longFrames: number;
}

/**
 * Applies the camera path one step per animation frame and records rAF-to-rAF intervals,
 * which include whatever rendering the framework does for that frame.
 */
export function measureCameraFrames(
  apply: (camera: Camera) => void,
  frames = CAMERA_FRAMES,
): Promise<FrameStats> {
  return new Promise((resolve) => {
    const intervals: number[] = [];
    let last = 0;
    let i = 0;
    const step = (t: number) => {
      if (last > 0) intervals.push(t - last);
      last = t;
      if (i >= frames) {
        resolve({ ...stats(intervals), longFrames: intervals.filter((x) => x > 25).length });
        return;
      }
      apply(cameraPath(i++));
      requestAnimationFrame(step);
    };
    requestAnimationFrame(step);
  });
}
