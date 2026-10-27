export type PointerKind = "pen" | "touch" | "mouse";

/**
 * One confirmed input point, stored exactly as captured (Q6, INV-2). `t` is monotone
 * milliseconds from stroke start. `pressure` is the raw Pointer Events value in [0,1],
 * including the 0.5 a device without pressure hardware reports while pressed. Optional
 * angles are present only when the device reported them.
 */
export interface InkPoint {
  x: number;
  y: number;
  t: number;
  pressure: number;
  tilt_x?: number;
  tilt_y?: number;
  altitude?: number;
  azimuth?: number;
}

/** Pressure Pointer Events reports for a pressed pointer that has no pressure hardware. */
export const UNREPORTED_PRESSURE = 0.5;

/**
 * Whether a sealed stroke carries real pressure data (Q6). Derived from the raw stored
 * points, never asserted by clients: false for mouse input or when every point has the
 * constant 0.5, so readers know to ignore constant pressure.
 */
export function pressureReported(
  pointer: PointerKind,
  points: readonly Pick<InkPoint, "pressure">[],
): boolean {
  return pointer !== "mouse" && points.some((p) => p.pressure !== UNREPORTED_PRESSURE);
}
