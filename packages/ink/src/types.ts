import type { InkPoint, PointerKind } from "@cboard/contracts";

export type { InkPoint, PointerKind };

export type EndState = "open" | "completed" | "interrupted" | "abandoned";
export type TerminalState = Exclude<EndState, "open">;

/** Immutable original-ink chunk (INV-2): written once, never updated or deleted. */
export interface StoredChunk {
  stroke_id: string;
  index: number;
  id: string;
  points: readonly InkPoint[];
  /** SHA-256 over canonical JSON of the raw points; equals the service's chunkDigest. */
  digest: string;
}

/** Mutable head metadata; not original ink. */
export interface StrokeHead {
  stroke_id: string;
  pointer_type: PointerKind;
  coordinate_space: string;
  chunk_count: number;
  end_state: EndState;
  /** Null while open; derived from the stored raw points at sealing (Q6). */
  pressure_reported: boolean | null;
}

export interface StoredStroke {
  head: StrokeHead;
  points: readonly InkPoint[];
}
