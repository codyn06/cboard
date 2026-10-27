import { b64Vecs, createShapeId, type Editor } from "tldraw";
import { shapeIdFor } from "./adapter.js";
import { INK_SHAPE } from "./inkShape.js";

/** tldraw-only diagnostics for browser tests; not part of the shared ink contract. */
export interface TldrawProbe {
  /** Ids of every shape in tldraw's store that projects an ink-core stroke. */
  inkShapeIds(): string[];
  /** Tries a tldraw-side edit of a locked ink shape the way a tool would (no lock override). */
  tryEditOriginal(strokeId: string): void;
  /** Runs tldraw's own undo; ink projections live outside its history. */
  tldrawUndo(): void;
  /**
   * Stores a stroke as tldraw's built-in draw shape, reads the encoded path back from the
   * store, and reports how far the decoded points drift from the stored originals.
   */
  drawShapeFidelity(strokeId: string): { stored: number; decoded: number; maxDeviation: number };
}

declare global {
  interface Window {
    __tldraw?: TldrawProbe;
  }
}

export function installProbe(editor: Editor): void {
  const original = (strokeId: string) => {
    const shape = editor.getShape(shapeIdFor(strokeId, "original"));
    if (shape?.type !== INK_SHAPE) throw new Error(`no ink shape for ${strokeId}`);
    return shape;
  };
  window.__tldraw = {
    inkShapeIds: () =>
      [...editor.getCurrentPageShapeIds()].filter(
        (id) => typeof editor.getShape(id)?.meta["cboardStroke"] === "string",
      ),
    tryEditOriginal: (strokeId) => {
      const shape = original(strokeId);
      editor.updateShape({
        id: shape.id,
        type: INK_SHAPE,
        x: shape.x + 50,
        props: { points: shape.props.points.map((p) => ({ ...p, x: p.x + 50 })) },
      });
      editor.deleteShapes([shape.id]);
    },
    tldrawUndo: () => {
      editor.undo();
    },
    drawShapeFidelity: (strokeId) => {
      const points = original(strokeId).props.points;
      const [first] = points;
      if (!first) throw new Error("empty stroke");
      const id = createShapeId(`probe-draw-${strokeId}`);
      const relative = points.map((p) => ({ x: p.x - first.x, y: p.y - first.y, z: p.pressure }));
      let decoded: { x: number; y: number }[] = [];
      editor.run(
        () => {
          editor.createShape({
            id,
            type: "draw",
            x: first.x,
            y: first.y,
            props: {
              segments: [{ type: "free", path: b64Vecs.encodePoints(relative) }],
              isPen: true,
            },
          });
          const stored = editor.getShape(id);
          if (stored?.type !== "draw") throw new Error("draw shape not stored");
          decoded = stored.props.segments.flatMap((s) =>
            b64Vecs
              .decodePoints(s.path, s.dim)
              .map((p) => ({ x: p.x + stored.x, y: p.y + stored.y })),
          );
          editor.deleteShapes([id]);
        },
        { history: "ignore" },
      );
      const maxDeviation = Math.max(
        0,
        ...points.map((p, i) =>
          Math.hypot(p.x - (decoded[i]?.x ?? NaN), p.y - (decoded[i]?.y ?? NaN)),
        ),
      );
      return { stored: points.length, decoded: decoded.length, maxDeviation };
    },
  };
}
