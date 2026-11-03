import type { ReactElement } from "react";

const POLY: Record<string, string> = {
  diamond: "8,1 15,8 8,15 1,8",
  triangle: "8,2 15,14 1,14",
  pentagon: "8,1 15,6 12,15 4,15 1,6",
  hexagon: "4,2 12,2 15,8 12,14 4,14 1,8",
  octagon: "5,1 11,1 15,5 15,11 11,15 5,15 1,11 1,5",
  star: "8,1 10,6 15,6 11,9.5 12.5,15 8,11.5 3.5,15 5,9.5 1,6 6,6",
  vee: "1,2 8,6 15,2 8,15",
  tag: "1,2 11,2 15,8 11,14 1,14",
  rhomboid: "4,2 15,2 12,14 1,14",
  "cut-rectangle": "3,1 13,1 15,3 15,13 13,15 3,15 1,13 1,3",
  "concave-hexagon": "3,2 13,2 11,8 13,14 3,14 5,8",
};

/** Small SVG approximating a Cytoscape node shape (legend). */
export function ShapeIcon({
  shape,
  color,
  size = 16,
}: {
  shape: string;
  color: string;
  size?: number;
}): ReactElement {
  const common = { fill: color, stroke: "rgba(0,0,0,.45)", strokeWidth: 1 };
  let el: ReactElement;
  const poly = POLY[shape];
  if (poly) el = <polygon points={poly} {...common} />;
  else if (shape === "ellipse") el = <ellipse cx="8" cy="8" rx="7" ry="5.5" {...common} />;
  else if (shape === "round-rectangle")
    el = <rect x="1" y="3" width="14" height="10" rx="3" {...common} />;
  else if (shape === "barrel") el = <rect x="1" y="3" width="14" height="10" rx="5" {...common} />;
  else el = <rect x="1" y="3" width="14" height="10" {...common} />;
  return (
    <svg width={size} height={size} viewBox="0 0 16 16" aria-hidden="true" focusable="false">
      {el}
    </svg>
  );
}
