import { pressureReported, type InkPoint, type Uuid } from "@cboard/contracts";
import { canonicalJson, sha256 } from "../canonical.js";
import { conflict, reject } from "../errors.js";
import { Obj } from "../payload.js";
import type { OpCtx, OpDef } from "../types.js";

/** Card targets (INV-21, WB-10): never a Proposal, another Card, or free-form JSON. */
const CARD_TARGET_KINDS = [
  "Source",
  "SourceSnapshot",
  "Excerpt",
  "Claim",
  "EvidenceRelationship",
  "Finding",
  "Decision",
] as const;
const IMMUTABLE_CARD_TARGETS: readonly string[] = ["SourceSnapshot", "Excerpt"];

function readBounds(o: Obj, key: string): { x: number; y: number; width: number; height: number } {
  const b = o.obj(key);
  const bounds = { x: b.num("x"), y: b.num("y"), width: b.num("width"), height: b.num("height") };
  b.done();
  if (bounds.width <= 0 || bounds.height <= 0) {
    throw reject("PAYLOAD_INVALID", `${key} needs positive width and height`);
  }
  return bounds;
}

function readPoint(o: Obj, key: string): { x: number; y: number } {
  const p = o.obj(key);
  const point = { x: p.num("x"), y: p.num("y") };
  p.done();
  return point;
}

function readSize(o: Obj, key: string): { width: number; height: number } {
  const s = o.obj(key);
  const size = { width: s.num("width"), height: s.num("height") };
  s.done();
  if (size.width <= 0 || size.height <= 0) {
    throw reject("PAYLOAD_INVALID", `${key} needs positive width and height`);
  }
  return size;
}

export const createBoard: OpDef = {
  action: "apply",
  isolation: "READ COMMITTED",
  effect: "presentation",
  prepare(raw) {
    const o = new Obj(raw, "payload");
    const boardId = o.uuid("board_id");
    const title = o.str("title");
    o.done();
    return {
      writes: [{ kind: "Board", id: boardId, mode: "create" }],
      resourceId: boardId,
      async run(ctx) {
        await ctx.create("Board", boardId, {
          title,
          owner_id: ctx.env.on_behalf_of,
          default_mode: "Manual",
        });
        return undefined;
      },
    };
  },
};

export const createFrame: OpDef = {
  action: "apply",
  isolation: "READ COMMITTED",
  effect: "presentation",
  prepare(raw) {
    const o = new Obj(raw, "payload");
    const frameId = o.uuid("frame_id");
    const boardId = o.uuid("board_id");
    const title = o.str("title");
    const bounds = readBounds(o, "bounds");
    o.done();
    return {
      writes: [
        { kind: "Frame", id: frameId, mode: "create" },
        { kind: "Board", id: boardId, mode: "rely" },
      ],
      resourceId: frameId,
      async run(ctx) {
        await ctx.require("Board", boardId);
        // Phase 0 frames are always Manual and unlocked; there is no Auto-mode shortcut.
        await ctx.create("Frame", frameId, {
          board_id: boardId,
          title,
          bounds,
          mode: "Manual",
          locked: false,
          auto_policy_ref: null,
        });
        return undefined;
      },
    };
  },
};

export const createCard: OpDef = {
  action: "apply",
  isolation: "SERIALIZABLE",
  effect: "presentation",
  prepare(raw) {
    const o = new Obj(raw, "payload");
    const cardId = o.uuid("card_id");
    const boardId = o.uuid("board_id");
    const frameId = o.optUuid("frame_id");
    const view = o.obj("view_of");
    const viewKind = view.oneOf("kind", CARD_TARGET_KINDS);
    const viewId = view.uuid("id");
    const mode = view.oneOf("mode", ["follow", "pinned"] as const);
    const viewRevision = view.has("revision") ? view.int("revision", 1) : null;
    view.done();
    const position = readPoint(o, "position");
    const size = readSize(o, "size");
    o.done();
    return {
      writes: [
        { kind: "Card", id: cardId, mode: "create" },
        { kind: "Board", id: boardId, mode: "rely" },
        ...(frameId ? [{ kind: "Frame" as const, id: frameId, mode: "rely" as const }] : []),
      ],
      resourceId: cardId,
      async run(ctx) {
        await ctx.require("Board", boardId);
        if (frameId) {
          const frame = await ctx.require("Frame", frameId);
          if (frame.content["board_id"] !== boardId) {
            throw reject("STRUCTURAL_VIOLATION", "frame does not belong to the board");
          }
          if (frame.content["locked"] === true) {
            throw reject("AUTHORIZATION_DENIED", "destination frame is locked");
          }
        }
        // INV-21: the target must already be applied; proposal JSON is not existence.
        const target = await ctx.current(viewKind, viewId);
        if (!target) throw reject("TARGET_NOT_APPLIED", `${viewKind} ${viewId} is not applied`);
        if (IMMUTABLE_CARD_TARGETS.includes(viewKind)) {
          if (mode !== "pinned" || viewRevision !== null) {
            throw reject("PAYLOAD_INVALID", `${viewKind} is pinned by ID without a revision`);
          }
        } else if (mode === "pinned") {
          if (viewRevision === null)
            throw reject("PAYLOAD_INVALID", "pinned view needs a revision");
          if (!(await ctx.tx.revision(ctx.env.workspace_id, viewKind, viewId, viewRevision))) {
            throw reject(
              "TARGET_NOT_APPLIED",
              `${viewKind} ${viewId} r${String(viewRevision)} is not applied`,
            );
          }
        } else if (viewRevision !== null) {
          throw reject("PAYLOAD_INVALID", "follow view takes no revision");
        }
        await ctx.create("Card", cardId, {
          board_id: boardId,
          frame_id: frameId,
          view_of: {
            kind: viewKind,
            id: viewId,
            mode,
            ...(viewRevision ? { revision: viewRevision } : {}),
          },
          position,
          size,
          locked: false,
        });
        return undefined;
      },
    };
  },
};

export const moveCard: OpDef = {
  action: "apply",
  isolation: "READ COMMITTED",
  effect: "presentation",
  prepare(raw) {
    const o = new Obj(raw, "payload");
    const cardId = o.uuid("card_id");
    const destination = o.optUuid("destination_frame_id");
    const position = readPoint(o, "position");
    o.done();
    return {
      writes: [
        { kind: "Card", id: cardId, mode: "update" },
        ...(destination
          ? [{ kind: "Frame" as const, id: destination, mode: "rely" as const }]
          : []),
      ],
      resourceId: cardId,
      async run(ctx) {
        const card = await ctx.require("Card", cardId);
        if (card.content["locked"] === true) throw reject("AUTHORIZATION_DENIED", "card is locked");
        if (destination) {
          const frame = await ctx.require("Frame", destination);
          if (frame.content["locked"] === true) {
            throw reject("AUTHORIZATION_DENIED", "destination frame is locked");
          }
          if (frame.content["board_id"] !== card.content["board_id"]) {
            throw reject("STRUCTURAL_VIOLATION", "frame does not belong to the card's board");
          }
        }
        await ctx.revise("Card", cardId, card.revision, {
          ...card.content,
          frame_id: destination,
          position,
        });
        return undefined;
      },
    };
  },
};

const OPTIONAL_ANGLES = ["tilt_x", "tilt_y", "altitude", "azimuth"] as const;

/** Raw points exactly as captured (Q6): pressure required, 0.5 included; angles only when reported. */
function readPoints(items: unknown[]): InkPoint[] {
  let lastT = -Infinity;
  return items.map((item, i) => {
    const p = new Obj(item, `chunk.points[${String(i)}]`);
    const point: InkPoint = {
      x: p.num("x"),
      y: p.num("y"),
      t: p.num("t"),
      pressure: p.num("pressure"),
    };
    if (point.pressure < 0 || point.pressure > 1) {
      throw reject("PAYLOAD_INVALID", "pressure must be in [0,1]");
    }
    for (const key of OPTIONAL_ANGLES) {
      if (p.has(key)) point[key] = p.num(key);
    }
    p.done();
    if (point.t < lastT) throw reject("PAYLOAD_INVALID", "point timestamps must be monotone");
    lastT = point.t;
    return point;
  });
}

/** Digest over the raw points the service verifies; clients compute it the same way. */
export function chunkDigest(points: unknown): string {
  return sha256(canonicalJson(points));
}

export const appendStrokeChunk: OpDef = {
  action: "apply",
  // Presentation path: conditional head update only, never Serializable (contracts: ink path).
  isolation: "READ COMMITTED",
  effect: "presentation",
  prepare(raw) {
    const o = new Obj(raw, "payload");
    const strokeId = o.uuid("stroke_id");
    const boardId = o.uuid("board_id");
    const frameId = o.optUuid("frame_id");
    const pointer = o.oneOf("pointer_type", ["pen", "touch", "mouse"] as const);
    const space = o.str("coordinate_space");
    const chunk = o.obj("chunk");
    const chunkId = chunk.uuid("id");
    const index = chunk.int("index");
    const points = readPoints(chunk.arr("points"));
    const digest = chunk.str("digest");
    chunk.done();
    const terminal = o.has("end_state")
      ? o.oneOf("end_state", ["completed", "interrupted", "abandoned"] as const)
      : null;
    o.done();
    return {
      writes: [
        { kind: "Stroke", id: strokeId, mode: index === 0 ? "create" : "update" },
        // The Board is deliberately not declared: its revision is unrelated to the ink (INV-2),
        // so an offline chunk must not go stale because someone edited the board. Existence and
        // workspace ownership are still checked in `run` through `ctx.require`.
      ],
      resourceId: strokeId,
      async run(ctx: OpCtx) {
        if (points.length === 0)
          throw reject("PAYLOAD_INVALID", "a chunk needs at least one point");
        if (chunkDigest(points) !== digest) {
          throw reject("PAYLOAD_INVALID", "chunk digest does not match its points");
        }
        await ctx.require("Board", boardId);
        // COL-02: the stroke precondition is enforced before any write or state validation.
        const stroke = index === 0 ? null : await ctx.require("Stroke", strokeId);
        const ws = ctx.env.workspace_id;
        await ctx.tx.insertStrokeChunk({
          workspace_id: ws,
          stroke_id: strokeId,
          idx: index,
          id: chunkId,
          points,
          digest,
          created_operation_id: ctx.env.operation_id,
        });
        // Q6: derived from all stored raw points when the stroke is sealed; null while open.
        const sealedFlag = async (): Promise<boolean | null> =>
          terminal === null
            ? null
            : pressureReported(pointer, await ctx.tx.strokePoints(ws, strokeId));
        if (stroke === null) {
          await ctx.create("Stroke", strokeId, {
            board_id: boardId,
            frame_id: frameId,
            pointer_type: pointer,
            coordinate_space: space,
            chunk_refs: [chunkId],
            end_state: terminal ?? "open",
            pressure_reported: await sealedFlag(),
          });
          return undefined;
        }
        if (stroke.content["end_state"] !== "open") {
          throw reject("STROKE_SEALED", "later chunks after sealing are rejected");
        }
        // Stroke metadata is fixed by the first chunk; a later chunk cannot restate it, so
        // the sealing flag is derived from the stored pointer type, never a client claim (Q6).
        const fixed = {
          board_id: boardId,
          frame_id: frameId,
          pointer_type: pointer,
          coordinate_space: space,
        };
        for (const [key, value] of Object.entries(fixed)) {
          if (stroke.content[key] !== value) {
            throw reject("PAYLOAD_INVALID", `${key} differs from the stroke's first chunk`);
          }
        }
        const refs = stroke.content["chunk_refs"] as Uuid[];
        if (index !== refs.length) {
          throw reject("PAYLOAD_INVALID", `chunk index must be ${String(refs.length)}`);
        }
        await ctx.revise("Stroke", strokeId, stroke.revision, {
          ...stroke.content,
          chunk_refs: [...refs, chunkId],
          end_state: terminal ?? "open",
          pressure_reported: await sealedFlag(),
        });
        return undefined;
      },
    };
  },
};

/**
 * Seals an open stroke without writing any chunk or point (INV-2); the client's last chunk
 * digest and count prove the server holds everything the client sent (T1).
 */
export const sealStroke: OpDef = {
  action: "apply",
  isolation: "READ COMMITTED",
  effect: "presentation",
  prepare(raw) {
    const o = new Obj(raw, "payload");
    const strokeId = o.uuid("stroke_id");
    const boardId = o.uuid("board_id");
    const endState = o.oneOf("end_state", ["completed", "interrupted", "abandoned"] as const);
    const count = o.int("expected_chunk_count");
    const lastDigest = o.str("last_chunk_digest");
    o.done();
    if (count < 1) throw reject("PAYLOAD_INVALID", "expected_chunk_count must be at least 1");
    return {
      writes: [
        { kind: "Stroke", id: strokeId, mode: "update" },
        // Board revision is no precondition of sealing (see appendStrokeChunk); the stroke's own
        // expected revision, chunk count and digest are what make the seal correct (INV-2).
      ],
      resourceId: strokeId,
      async run(ctx: OpCtx) {
        await ctx.require("Board", boardId);
        const ws = ctx.env.workspace_id;
        const stroke = await ctx.require("Stroke", strokeId);
        if (stroke.content["board_id"] !== boardId) {
          throw reject("STRUCTURAL_VIOLATION", "stroke does not belong to this board");
        }
        if (stroke.content["end_state"] !== "open") {
          throw reject("STROKE_SEALED", "the stroke is already sealed");
        }
        const first = await ctx.tx.revision(ws, "Stroke", strokeId, 1);
        if (first?.created_by.id !== ctx.env.actor.id) {
          throw reject("AUTHORIZATION_DENIED", "only the stroke's creator may seal it");
        }
        const refs = stroke.content["chunk_refs"] as Uuid[];
        if (refs.length !== count) {
          throw conflict("STALE_PRECONDITION", [
            { kind: "Stroke", id: strokeId, revision: stroke.revision },
          ]);
        }
        const stored = await ctx.tx.strokeChunkDigest(ws, strokeId, count - 1);
        if (stored !== lastDigest) {
          throw reject("STROKE_DIGEST_MISMATCH", "last chunk digest differs from the stored chunk");
        }
        const pointer = stroke.content["pointer_type"] as "pen" | "touch" | "mouse";
        // The conditional head update uses the envelope's expected revision (COL-02), so a head that
        // advanced after the client read it conflicts instead of being overwritten.
        const expected = ctx.env.targets.find(
          (t) => t.kind === "Stroke" && t.id === strokeId,
        )?.expected_revision;
        if (expected === null || expected === undefined) {
          throw reject("ENVELOPE_INVALID", "the Stroke target must carry an expected_revision");
        }
        await ctx.revise("Stroke", strokeId, expected, {
          ...stroke.content,
          end_state: endState,
          pressure_reported: pressureReported(pointer, await ctx.tx.strokePoints(ws, strokeId)),
        });
        return undefined;
      },
    };
  },
};
