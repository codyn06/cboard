import type { BoardView, FrameworkAdapter } from "@cboard/ink-core";
import { createShapeId, type Editor, type TLShape, type TLShapeId } from "tldraw";
import { INK_SHAPE, type InkShape } from "./inkShape.js";

type Layer = "original" | "fitted";

/** Shape meta marking which cleanup layer a tldraw shape presents; `hidden` drives visibility. */
export interface InkMeta {
  cboardStroke: string;
  cboardLayer: Layer;
  hidden: boolean;
}

export const shapeIdFor = (strokeId: string, layer: Layer): TLShapeId =>
  createShapeId(`${layer}-${strokeId}`);

export function inkMeta(shape: TLShape): InkMeta | null {
  const m = shape.meta;
  if (typeof m["cboardStroke"] !== "string") return null;
  return {
    cboardStroke: m["cboardStroke"],
    cboardLayer: m["cboardLayer"] === "fitted" ? "fitted" : "original",
    hidden: m["hidden"] === true,
  };
}

const sameJson = (a: unknown, b: unknown): boolean => JSON.stringify(a) === JSON.stringify(b);

/**
 * tldraw renders what ink-core's store holds and nothing else (INV-2): every write here is
 * a one-way projection of the BoardView, outside tldraw's undo history, onto locked shapes.
 */
export class TldrawAdapter implements FrameworkAdapter {
  readonly name = "tldraw";

  constructor(private readonly editor: Editor) {}

  render(view: BoardView): void {
    const editor = this.editor;
    editor.run(
      () => {
        const wanted = new Set<TLShapeId>();
        for (const stroke of view.strokes) {
          const id = stroke.head.stroke_id;
          const layers = view.layers(id);
          const originalId = shapeIdFor(id, "original");
          wanted.add(originalId);
          const points = stroke.points.map((p) => ({ x: p.x, y: p.y, pressure: p.pressure }));
          const meta: InkMeta = {
            cboardStroke: id,
            cboardLayer: "original",
            hidden: layers.active !== "original",
          };
          const existing = editor.getShape(originalId);
          if (!existing) {
            editor.createShape<InkShape>({
              id: originalId,
              type: INK_SHAPE,
              x: 0,
              y: 0,
              isLocked: true,
              meta: { ...meta },
              props: { strokeId: id, points },
            });
          } else if (
            existing.type !== INK_SHAPE ||
            existing.props.points.length !== points.length ||
            !sameJson(existing.meta, meta)
          ) {
            editor.updateShape<InkShape>({
              id: originalId,
              type: INK_SHAPE,
              meta: { ...meta },
              props: { strokeId: id, points },
            });
          }

          const fit = layers.fitted;
          if (!fit) continue;
          const fittedId = shapeIdFor(id, "fitted");
          wanted.add(fittedId);
          const fitMeta: InkMeta = {
            cboardStroke: id,
            cboardLayer: "fitted",
            hidden: layers.active !== "fitted",
          };
          const geo = {
            id: fittedId,
            type: "geo" as const,
            x: fit.x,
            y: fit.y,
            isLocked: true,
            meta: { ...fitMeta },
            props: {
              geo: "rectangle" as const,
              w: Math.max(fit.width, 1),
              h: Math.max(fit.height, 1),
              color: "blue" as const,
              dash: "solid" as const,
              size: "s" as const,
            },
          };
          if (editor.getShape(fittedId)) editor.updateShape(geo);
          else editor.createShape(geo);
        }
        const stale = [...editor.getCurrentPageShapeIds()].filter((sid) => {
          const s = editor.getShape(sid);
          return s !== undefined && inkMeta(s) !== null && !wanted.has(sid);
        });
        if (stale.length > 0) editor.deleteShapes(stale);
      },
      { history: "ignore", ignoreShapeLock: true },
    );
  }

  /** The original layer's points as tldraw's store holds them, in page coordinates. */
  renderedPoints(strokeId: string): readonly { x: number; y: number; pressure?: number }[] | null {
    const shape = this.editor.getShape(shapeIdFor(strokeId, "original"));
    if (shape?.type !== INK_SHAPE) return null;
    return shape.props.points.map((p) => ({
      x: p.x + shape.x,
      y: p.y + shape.y,
      pressure: p.pressure,
    }));
  }

  /** Which layer tldraw is showing, read from the tldraw store rather than ink-core state. */
  renderedLayer(strokeId: string): "original" | "fitted" | "none" {
    for (const layer of ["fitted", "original"] as const) {
      const shape = this.editor.getShape(shapeIdFor(strokeId, layer));
      if (shape && inkMeta(shape) && !this.editor.isShapeHidden(shape)) return layer;
    }
    return "none";
  }
}
