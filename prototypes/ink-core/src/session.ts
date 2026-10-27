import { PointerCapture, type CaptureCapabilities, type ToCanvas } from "./capture.js";
import { CleanupSession, type CleanupLayers } from "./cleanup.js";
import { fixture, replayFixture, type ReplayOptions } from "./fixtures.js";
import { LiveOverlay, type ToScreen } from "./overlay.js";
import { StrokeRecorder, type FlushRecord } from "./recorder.js";
import type { ChunkStore } from "./store.js";
import type { StoredChunk, StoredStroke } from "./types.js";

/** What a framework adapter renders: stored original strokes plus their cleanup layers. */
export interface BoardView {
  strokes: readonly StoredStroke[];
  layers(strokeId: string): CleanupLayers;
}

/** The only framework-specific part: render the view; never write ink back (INV-2). */
export interface FrameworkAdapter {
  readonly name: string;
  render(view: BoardView): void;
  /** Points as the framework holds them for a stroke's original layer, for fidelity checks. */
  renderedPoints(strokeId: string): readonly { x: number; y: number; pressure?: number }[] | null;
  /** Which layer the framework currently shows for a stroke. */
  renderedLayer(strokeId: string): "original" | "fitted" | "none";
}

export interface InkSessionOptions {
  store: ChunkStore;
  captureElement: HTMLElement;
  overlayCanvas: HTMLCanvasElement;
  toCanvas: ToCanvas;
  toScreen: ToScreen;
  adapter: FrameworkAdapter;
}

/** Hook exposed on `window.__ink` so browser tests drive both prototypes identically. */
export interface InkPrototypeHook {
  framework: string;
  capabilities: CaptureCapabilities;
  recovered: readonly string[];
  replay(name: string, options?: ReplayOptions): Promise<void>;
  idle(): Promise<void>;
  strokes(): Promise<StoredStroke[]>;
  chunks(strokeId: string): Promise<StoredChunk[]>;
  flushes(): readonly FlushRecord[];
  predictedDrawn(): number;
  errors(): readonly string[];
  recognize(strokeId: string): Promise<number>;
  applyCleanup(strokeId: string): Promise<void>;
  showOriginal(strokeId: string): Promise<void>;
  undo(): Promise<void>;
  layers(strokeId: string): CleanupLayers;
  renderedPoints(strokeId: string): readonly { x: number; y: number; pressure?: number }[] | null;
  renderedLayer(strokeId: string): "original" | "fitted" | "none";
}

declare global {
  interface Window {
    __ink?: InkPrototypeHook;
  }
}

/** Framework-independent ink session: capture -> recorder -> store -> adapter render. */
export class InkSession {
  readonly cleanup = new CleanupSession();
  readonly errors: string[] = [];
  private readonly overlay: LiveOverlay;
  private readonly recorder: StrokeRecorder;
  private readonly capture: PointerCapture;
  private strokes: StoredStroke[] = [];
  private recovered: string[] = [];
  private refreshing: Promise<void> = Promise.resolve();

  constructor(private readonly options: InkSessionOptions) {
    this.overlay = new LiveOverlay(options.overlayCanvas, options.toScreen);
    this.recorder = new StrokeRecorder(options.store, {
      predicted: (points) => {
        this.overlay.setPredicted(points);
      },
      live: (_id, points) => {
        this.overlay.setLive(points);
      },
      committed: () => {
        this.refresh().catch((error: unknown) => {
          this.fail(error);
        });
      },
      error: (error) => {
        this.fail(error);
      },
    });
    this.capture = new PointerCapture(options.captureElement, options.toCanvas, {
      begin: (pointer) => {
        this.recorder.begin(pointer);
      },
      points: (points) => {
        this.recorder.points(points);
      },
      predicted: (points) => {
        this.recorder.predicted(points);
      },
      end: (state) => {
        this.recorder.end(state);
        void this.recorder.idle().then(() => {
          this.overlay.clear();
        });
      },
    });
  }

  /** Recovers interrupted strokes from a previous crash, renders, then starts capture. */
  async start(): Promise<() => void> {
    this.recovered = await this.options.store.recover();
    await this.refresh();
    return this.capture.attach();
  }

  /** Serialized so an older read can never overwrite a newer view. */
  refresh(): Promise<void> {
    this.refreshing = this.refreshing.then(async () => {
      this.strokes = await this.options.store.strokes();
      this.render();
    });
    return this.refreshing;
  }

  hook(): InkPrototypeHook {
    const points = (id: string) => {
      const stroke = this.strokes.find((s) => s.head.stroke_id === id);
      if (!stroke) throw new Error(`no stroke ${id}`);
      return stroke.points;
    };
    const adapter = this.options.adapter;
    return {
      framework: adapter.name,
      capabilities: this.capture.capabilities,
      recovered: this.recovered,
      replay: (name, opts) => replayFixture(this.options.captureElement, fixture(name), opts),
      idle: () => this.recorder.idle().then(() => this.refresh()),
      strokes: () => this.options.store.strokes(),
      chunks: (id) => this.options.store.chunks(id),
      flushes: () => this.recorder.flushes,
      predictedDrawn: () => this.overlay.predictedDrawn,
      errors: () => this.errors,
      recognize: (id) => {
        const score = this.cleanup.recognize(id, points(id)).score;
        this.render();
        return Promise.resolve(score);
      },
      applyCleanup: (id) => {
        this.cleanup.apply(id, points(id));
        this.render();
        return Promise.resolve();
      },
      showOriginal: (id) => {
        this.cleanup.showOriginal(id);
        this.render();
        return Promise.resolve();
      },
      undo: () => {
        this.cleanup.undo();
        this.render();
        return Promise.resolve();
      },
      layers: (id) => this.cleanup.of(id),
      renderedPoints: (id) => adapter.renderedPoints(id),
      renderedLayer: (id) => adapter.renderedLayer(id),
    };
  }

  private render(): void {
    this.options.adapter.render({ strokes: this.strokes, layers: (id) => this.cleanup.of(id) });
  }

  private fail(error: unknown): void {
    this.errors.push(error instanceof Error ? `${error.name}: ${error.message}` : String(error));
    console.error(error);
  }
}
