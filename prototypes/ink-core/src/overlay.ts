import type { InkPoint } from "@cboard/ink";

export type ToScreen = (x: number, y: number) => { x: number; y: number };

/**
 * Transient drawing surface above the framework canvas: the live stroke while it is being
 * captured and predicted points ahead of it (WB-03). Nothing drawn here is stored.
 */
export class LiveOverlay {
  private live: readonly InkPoint[] = [];
  private predicted: readonly InkPoint[] = [];
  /** Count of predicted points drawn so far; lets tests prove prediction was exercised. */
  predictedDrawn = 0;

  constructor(
    private readonly canvas: HTMLCanvasElement,
    private readonly toScreen: ToScreen,
  ) {}

  setLive(points: readonly InkPoint[]): void {
    this.live = points;
    this.draw();
  }

  setPredicted(points: readonly InkPoint[]): void {
    this.predicted = points;
    this.predictedDrawn += points.length;
    this.draw();
  }

  clear(): void {
    this.live = [];
    this.predicted = [];
    this.draw();
  }

  private draw(): void {
    const canvas = this.canvas;
    const ratio = window.devicePixelRatio;
    const { width, height } = canvas.getBoundingClientRect();
    if (canvas.width !== Math.round(width * ratio)) canvas.width = Math.round(width * ratio);
    if (canvas.height !== Math.round(height * ratio)) canvas.height = Math.round(height * ratio);
    const ctx = canvas.getContext("2d");
    if (!ctx) throw new Error("2d context unavailable");
    ctx.setTransform(ratio, 0, 0, ratio, 0, 0);
    ctx.clearRect(0, 0, width, height);
    this.stroke(ctx, this.live, "#1f2937", []);
    const last = this.live.at(-1);
    this.stroke(ctx, last ? [last, ...this.predicted] : this.predicted, "#2563eb", [4, 4]);
  }

  private stroke(
    ctx: CanvasRenderingContext2D,
    points: readonly InkPoint[],
    color: string,
    dash: number[],
  ): void {
    if (points.length < 2) return;
    ctx.strokeStyle = color;
    ctx.lineWidth = 2;
    ctx.lineCap = "round";
    ctx.lineJoin = "round";
    ctx.setLineDash(dash);
    ctx.beginPath();
    points.forEach((p, i) => {
      const s = this.toScreen(p.x, p.y);
      if (i === 0) ctx.moveTo(s.x, s.y);
      else ctx.lineTo(s.x, s.y);
    });
    ctx.stroke();
  }
}
