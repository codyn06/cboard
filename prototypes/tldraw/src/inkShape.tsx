import {
  Circle2d,
  Polyline2d,
  ShapeUtil,
  SVGContainer,
  T,
  Vec,
  type RecordProps,
  type TLShape,
} from "tldraw";

export const INK_SHAPE = "cboard-ink";

export interface InkShapePoint {
  x: number;
  y: number;
  pressure: number;
}

export interface InkShapeProps {
  /** ink-core stroke id this shape renders; ink-core's store is the source of truth. */
  strokeId: string;
  /** Raw page-space points copied verbatim from the stored stroke (no encoding, INV-2). */
  points: InkShapePoint[];
}

declare module "tldraw" {
  export interface TLGlobalShapePropsMap {
    [INK_SHAPE]: InkShapeProps;
  }
}

export type InkShape = TLShape<typeof INK_SHAPE>;

/**
 * Read-only view of one stored original stroke. Unlike tldraw's built-in draw shape, which
 * delta-encodes points as Float16 base64, this keeps the raw numbers so the rendered copy
 * of the original layer is exact. The shape sits at page (0,0), so props are page points.
 */
export class InkShapeUtil extends ShapeUtil<InkShape> {
  static override type = INK_SHAPE;
  static override props: RecordProps<InkShape> = {
    strokeId: T.string,
    points: T.arrayOf(T.object({ x: T.number, y: T.number, pressure: T.number })),
  };

  getDefaultProps(): InkShapeProps {
    return { strokeId: "", points: [] };
  }

  override canEdit(): boolean {
    return false;
  }
  override canResize(): boolean {
    return false;
  }
  override canSnap(): boolean {
    return false;
  }
  override canBind(): boolean {
    return false;
  }
  override hideRotateHandle(): boolean {
    return true;
  }
  override hideResizeHandles(): boolean {
    return true;
  }

  getGeometry(shape: InkShape) {
    const points = shape.props.points.map((p) => new Vec(p.x, p.y));
    const [first] = points;
    if (points.length < 2 || !first) {
      return new Circle2d({ x: first?.x ?? 0, y: first?.y ?? 0, radius: 1, isFilled: true });
    }
    return new Polyline2d({ points });
  }

  component(shape: InkShape) {
    return (
      <SVGContainer>
        <polyline
          points={shape.props.points.map((p) => `${String(p.x)},${String(p.y)}`).join(" ")}
          fill="none"
          stroke="#1f2937"
          strokeWidth={2}
          strokeLinecap="round"
          strokeLinejoin="round"
        />
      </SVGContainer>
    );
  }

  getIndicatorPath(shape: InkShape): Path2D {
    const path = new Path2D();
    shape.props.points.forEach((p, i) => {
      if (i === 0) path.moveTo(p.x, p.y);
      else path.lineTo(p.x, p.y);
    });
    return path;
  }
}
