import { randomInt, randomUUID } from "node:crypto";
import { AccessError, AccessService, type GraphPrincipal } from "@cboard/access";
import { generateKeyBetween } from "fractional-indexing";
import type pg from "pg";
import { z } from "zod";
import { elementProblem, isUuid } from "./store.js";
import type { WireElement } from "@cboard/board-protocol";

const id = z.string().min(1).max(128);
const raw = z.record(z.string(), z.unknown());
// Zod 4 numbers reject non-finite values by default.
const finite = z.number();
const point = z.tuple([finite, finite]);
const arrowhead = z.enum([
  "arrow",
  "bar",
  "dot",
  "circle",
  "circle_outline",
  "triangle",
  "triangle_outline",
  "diamond",
  "diamond_outline",
  "crowfoot_one",
  "crowfoot_many",
  "crowfoot_one_or_many",
]);
const binding = z
  .object({ elementId: id, focus: finite, gap: finite, fixedPoint: point.nullable().optional() })
  .strict();
// A current-format renderer contract. Legacy fields (font, boundElementIds, etc.)
// are deliberately not accepted: Excalidraw's legacy restore paths assume their types.
const rendererFields = z
  .object({
    type: z.enum(["rectangle", "ellipse", "diamond", "text", "arrow", "line", "freedraw", "frame"]),
    x: finite,
    y: finite,
    width: finite.nonnegative(),
    height: finite.nonnegative(),
    angle: finite,
    strokeColor: z.string().max(100),
    backgroundColor: z.string().max(100),
    fillStyle: z.enum(["solid", "hachure", "cross-hatch", "zigzag"]),
    strokeWidth: finite.min(0).max(100),
    strokeStyle: z.enum(["solid", "dashed", "dotted"]),
    roughness: finite.min(0).max(10),
    opacity: finite.min(0).max(100),
    groupIds: z.array(id).max(200),
    frameId: id.nullable(),
    boundElements: z
      .array(z.object({ id, type: z.enum(["text", "arrow"]) }).strict())
      .max(200)
      .nullable(),
    link: z.string().max(4096).nullable(),
    locked: z.boolean(),
    roundness: z
      .object({ type: z.number().int().min(1).max(3), value: finite.nonnegative().optional() })
      .strict()
      .nullable(),
    text: z.string(),
    originalText: z.string(),
    fontSize: finite.positive().max(1000),
    fontFamily: z.number().int().min(1).max(10),
    textAlign: z.enum(["left", "center", "right"]),
    verticalAlign: z.enum(["top", "middle", "bottom"]),
    containerId: id.nullable(),
    autoResize: z.boolean(),
    lineHeight: finite.positive().max(10),
    baseline: finite,
    points: z.array(point).min(1).max(10000),
    startBinding: binding.nullable(),
    endBinding: binding.nullable(),
    startArrowhead: arrowhead.nullable(),
    endArrowhead: arrowhead.nullable(),
    elbowed: z.boolean(),
    pressures: z.array(finite.min(0).max(1)).max(10000),
    simulatePressure: z.boolean(),
    lastCommittedPoint: point.nullable(),
    name: z.string().max(1000).nullable(),
    customData: z.record(z.string(), z.unknown()),
  })
  .partial()
  .strict();
// z.object strips unknown legacy properties from existing agent-owned rows.
const renderedElement = z
  .object({
    ...rendererFields.shape,
    id,
    version: z.number().int().positive(),
    versionNonce: z.number().int(),
    index: z.string().nullable(),
    isDeleted: z.boolean(),
    seed: z.number().int(),
    updated: finite,
  })
  .superRefine((element, ctx) => {
    if (element.type === "text" && typeof element.text !== "string")
      ctx.addIssue({ code: "custom", message: "Text elements need text" });
    if (["line", "arrow", "freedraw"].includes(element.type ?? "") && !element.points?.length)
      ctx.addIssue({ code: "custom", message: "Linear elements need points" });
    if (["line", "arrow"].includes(element.type ?? "") && (element.points?.length ?? 0) < 2)
      ctx.addIssue({ code: "custom", message: "Lines and arrows need two points" });
    if (
      element.type === "freedraw" &&
      (!Array.isArray(element.pressures) ||
        typeof element.simulatePressure !== "boolean" ||
        (!element.simulatePressure && element.pressures.length !== element.points?.length))
    )
      ctx.addIssue({
        code: "custom",
        message: "Freehand strokes need valid pressure samples or simulated pressure",
      });
  });
export const agentBoardOpSchema = z.discriminatedUnion("op", [
  z
    .object({
      op: z.literal("create"),
      base_version: z.literal(0),
      client_id: id.optional(),
      element: raw,
    })
    .strict(),
  z
    .object({
      op: z.literal("update"),
      element_id: id,
      base_version: z.number().int().min(1).max(2147483646),
      element: raw,
    })
    .strict(),
  z
    .object({
      op: z.literal("delete"),
      element_id: id,
      base_version: z.number().int().min(1).max(2147483646),
    })
    .strict(),
]);
export const agentBoardOpsSchema = z.array(agentBoardOpSchema).min(1).max(200);
export type AgentBoardOp = z.infer<typeof agentBoardOpSchema>;
export const boardReadSchema = z
  .object({
    project_id: z.uuid(),
    board_id: z.uuid(),
    cursor: z.string().min(1).max(128).optional(),
    element_id: id.optional(),
    limit: z.number().int().min(1).max(200).default(100),
  })
  .strict();
export const snapshotSchema = z
  .object({ project_id: z.uuid(), board_id: z.uuid(), format: z.literal("svg").default("svg") })
  .strict();
export const SNAPSHOT_MAX_ELEMENTS = 5000;
export const SNAPSHOT_MAX_SCENE_BYTES = 8 * 1024 * 1024;
export const SNAPSHOT_MAX_FILE_BYTES = 4 * 1024 * 1024;
export const createAiBoardSchema = z
  .object({
    project_id: z.uuid(),
    name: z.string().trim().min(1).max(200),
    source_board_ids: z.array(z.uuid()).max(20).optional(),
  })
  .strict();

interface Board {
  id: string;
  project_id: string;
  surface: "human" | "ai";
  name: string;
  source_board_ids: string[] | null;
}
interface Row {
  element_id: string;
  version: number;
  version_nonce: number;
  index: string | null;
  is_deleted: boolean;
  data: Record<string, unknown>;
  author_kind: string;
  author_id: string;
  last_editor_kind: string;
  last_editor_id: string;
  seq: string;
}
function element(row: Row): Record<string, unknown> & {
  id: string;
  version: number;
  index: string | null;
  isDeleted: boolean;
} {
  return {
    ...row.data,
    id: row.element_id,
    version: row.version,
    versionNonce: row.version_nonce,
    index: row.index,
    isDeleted: row.is_deleted,
    author_kind: row.author_kind,
    author_id: row.author_id,
    last_editor_kind: row.last_editor_kind,
    last_editor_id: row.last_editor_id,
  };
}
const forbidden = new Set([
  "id",
  "version",
  "versionNonce",
  "index",
  "isDeleted",
  "updated",
  "seed",
  "author_kind",
  "author_id",
  "last_editor_kind",
  "last_editor_id",
  "authorKind",
  "authorId",
  "lastEditorKind",
  "lastEditorId",
  "createdByKind",
  "createdBy",
  "created_by",
  "created_by_kind",
  "seq",
]);
function validateRaw(value: Record<string, unknown>) {
  if (Object.keys(value).some((key) => forbidden.has(key)))
    throw new AccessError(400, "SERVER_METADATA");
  if (!rendererFields.safeParse(value).success) throw new AccessError(400, "INVALID_ELEMENT");
}
/** Only Excalidraw references are rewritten; arbitrary text/content remains data. */
function references(value: Record<string, unknown>, ids: Map<string, string>) {
  const out = { ...value };
  for (const key of ["containerId", "frameId"])
    if (typeof out[key] === "string") out[key] = ids.get(out[key]) ?? out[key];
  if (Array.isArray(out.boundElements))
    out.boundElements = out.boundElements.map((b: unknown) => {
      if (typeof b !== "object" || b === null) throw new AccessError(400, "INVALID_BINDING");
      const ref = b as Record<string, unknown>;
      return { ...ref, id: typeof ref.id === "string" ? (ids.get(ref.id) ?? ref.id) : ref.id };
    });
  for (const key of ["startBinding", "endBinding"]) {
    const binding = out[key];
    if (typeof binding === "object" && binding !== null) {
      const ref = binding as Record<string, unknown>;
      out[key] = {
        ...ref,
        elementId:
          typeof ref.elementId === "string"
            ? (ids.get(ref.elementId) ?? ref.elementId)
            : ref.elementId,
      };
    }
  }
  return out;
}

/** PAT-only writes, runtime-role SQL, no browser identity or socket capability. */
export class AgentBoardService {
  constructor(
    private readonly pool: pg.Pool,
    private readonly access = new AccessService(pool),
    private readonly notifyChanged: (boardId: string) => Promise<void> = async () => {},
  ) {}
  private async tx<T>(fn: (db: pg.PoolClient) => Promise<T>): Promise<T> {
    const db = await this.pool.connect();
    let discard = false;
    try {
      await db.query("BEGIN");
      const result = await fn(db);
      await db.query("COMMIT");
      return result;
    } catch (e) {
      // A failed ROLLBACK leaves the session mid-transaction: destroy it, never pool it.
      discard = await db.query("ROLLBACK").then(
        () => false,
        () => true,
      );
      throw e;
    } finally {
      db.release(discard);
    }
  }
  private async board(db: pg.PoolClient, projectId: string, boardId: string): Promise<Board> {
    if (!isUuid(boardId)) throw new AccessError(404, "not_found");
    const row = (
      await db.query<Board>(
        "SELECT id,project_id,surface,name,source_board_ids FROM whiteboards WHERE id=$1 AND project_id=$2 AND NOT archived FOR SHARE",
        [boardId, projectId],
      )
    ).rows[0];
    if (!row) throw new AccessError(404, "not_found");
    return row;
  }
  async listBoards(principal: GraphPrincipal, projectId: string, cursor?: string) {
    return this.tx(async (db) => {
      await this.access.authorize(principal, projectId, "board.read", db);
      if (cursor && !isUuid(cursor)) throw new AccessError(400, "INVALID_CURSOR");
      const rows = (
        await db.query<Board>(
          "SELECT id,project_id,surface,name,source_board_ids FROM whiteboards WHERE project_id=$1 AND NOT archived AND ($2::uuid IS NULL OR id>$2) ORDER BY id LIMIT 101",
          [projectId, cursor ?? null],
        )
      ).rows;
      const boards = rows.slice(0, 100);
      return {
        boards,
        truncated: rows.length > 100,
        next_cursor: rows.length > 100 ? boards.at(-1)?.id : null,
      };
    });
  }
  async createAiBoard(
    principal: GraphPrincipal,
    projectId: string,
    name: string,
    sources: string[] = [],
  ) {
    const args = createAiBoardSchema.parse({
      project_id: projectId,
      name,
      source_board_ids: sources,
    });
    return this.tx(async (db) => {
      await this.access.authorize(principal, projectId, "board.write", db, "ai");
      if (principal.kind !== "agent") throw new AccessError(403, "forbidden");
      const unique = [...new Set(args.source_board_ids)];
      for (const source of unique) {
        const b = await this.board(db, projectId, source);
        if (b.surface !== "human") throw new AccessError(400, "INVALID_SOURCE_BOARD");
      }
      const b = (
        await db.query<Board>(
          `INSERT INTO whiteboards(id,project_id,surface,name,created_by,created_by_kind,source_board_ids)
        VALUES($1,$2,'ai',$3,$4,'agent',$5) RETURNING id,project_id,surface,name,source_board_ids`,
          [randomUUID(), projectId, args.name, principal.id, unique],
        )
      ).rows[0];
      if (!b) throw new Error("board insert returned no row");
      return b;
    });
  }
  async readBoard(
    principal: GraphPrincipal,
    projectId: string,
    boardId: string,
    surface: "human" | "ai",
    cursor?: string,
    limit = 100,
    elementId?: string,
  ) {
    const args = boardReadSchema.parse({
      project_id: projectId,
      board_id: boardId,
      cursor,
      limit,
      element_id: elementId,
    });
    return this.tx(async (db) => {
      await this.access.authorize(principal, projectId, "board.read", db);
      const board = await this.board(db, projectId, boardId);
      if (board.surface !== surface) throw new AccessError(400, "WRONG_SURFACE");
      const rows = (
        await db.query<Row>(
          `SELECT * FROM whiteboard_elements WHERE board_id=$1 AND ($2::text IS NULL OR element_id COLLATE "C">$2 COLLATE "C") AND ($4::text IS NULL OR element_id=$4) ORDER BY element_id COLLATE "C" LIMIT $3`,
          [boardId, args.cursor ?? null, args.limit + 1, args.element_id ?? null],
        )
      ).rows;
      const elements: ReturnType<typeof element>[] = [];
      let bytes = 0;
      for (const row of rows.slice(0, args.limit)) {
        const e = element(row);
        const size = Buffer.byteLength(JSON.stringify(e));
        if (elements.length && bytes + size > 384 * 1024) break;
        elements.push(e);
        bytes += size;
      }
      const truncated = rows.length > elements.length;
      const digest = [...elements]
        .filter((e) => !e.isDeleted)
        .sort((a, b) => Number(a.y ?? 0) - Number(b.y ?? 0) || Number(a.x ?? 0) - Number(b.x ?? 0))
        .map((e) => ({
          id: e.id,
          type: e.type,
          text: typeof e.text === "string" ? e.text.slice(0, 2000) : undefined,
          x: e.x,
          y: e.y,
          width: e.width,
          height: e.height,
          frameId: e.frameId,
          containerId: e.containerId,
          boundElements: e.boundElements,
          startBinding: e.startBinding,
          endBinding: e.endBinding,
        }));
      return {
        board,
        elements,
        digest: {
          untrusted: true,
          reading_order: "top-to-bottom, left-to-right within this page",
          elements: digest,
        },
        untrusted: true,
        truncated,
        next_cursor: truncated ? elements.at(-1)?.id : null,
      };
    });
  }
  /**
   * Every live element and referenced image of one board, read in a single transaction, for a
   * whole-board snapshot (T8). Refuses boards past the render budget rather than drawing part.
   */
  async snapshotScene(principal: GraphPrincipal, projectId: string, boardId: string) {
    const args = snapshotSchema.parse({ project_id: projectId, board_id: boardId });
    return this.tx(async (db) => {
      await this.access.authorize(principal, args.project_id, "board.read", db);
      const board = await this.board(db, args.project_id, args.board_id);
      const seq = Number(
        (
          await db.query<{ seq: string }>("SELECT seq FROM whiteboard_seq WHERE board_id=$1", [
            board.id,
          ])
        ).rows[0]?.seq ?? 0,
      );
      const rows = (
        await db.query<Row>(
          `SELECT * FROM whiteboard_elements WHERE board_id=$1 AND NOT is_deleted ORDER BY index COLLATE "C" NULLS FIRST, element_id COLLATE "C" LIMIT $2`,
          [board.id, SNAPSHOT_MAX_ELEMENTS + 1],
        )
      ).rows;
      if (rows.length > SNAPSHOT_MAX_ELEMENTS) throw new AccessError(413, "BOARD_TOO_LARGE");
      const elements = rows.map(element);
      if (Buffer.byteLength(JSON.stringify(elements)) > SNAPSHOT_MAX_SCENE_BYTES)
        throw new AccessError(413, "BOARD_TOO_LARGE");
      const fileIds = [
        ...new Set(
          elements
            .filter((e) => e.type === "image" && typeof e.fileId === "string")
            .map((e) => String(e.fileId))
            .filter((id) => /^[0-9a-f]{64}$/.test(id)),
        ),
      ];
      const files: { id: string; mimeType: string; dataURL: string }[] = [];
      let fileBytes = 0;
      if (fileIds.length) {
        const stored = (
          await db.query<{ sha256: string; mime: string; data: Buffer }>(
            "SELECT sha256, mime, data FROM whiteboard_files WHERE board_id=$1 AND sha256=ANY($2) ORDER BY sha256",
            [board.id, fileIds],
          )
        ).rows;
        // Images past the budget are left out; Excalidraw draws its placeholder instead.
        for (const f of stored) {
          if (fileBytes + f.data.length > SNAPSHOT_MAX_FILE_BYTES) continue;
          fileBytes += f.data.length;
          files.push({
            id: f.sha256,
            mimeType: f.mime,
            dataURL: `data:${f.mime};base64,${f.data.toString("base64")}`,
          });
        }
      }
      return { board, seq, elements, files, omitted_files: fileIds.length - files.length };
    });
  }
  async applyAiBoardOps(
    principal: GraphPrincipal,
    projectId: string,
    boardId: string,
    input: unknown,
  ) {
    if (Buffer.byteLength(JSON.stringify(input)) > 1024 * 1024)
      throw new AccessError(413, "SIZE_LIMIT");
    const ops = agentBoardOpsSchema.parse(input);
    const ids = new Map<string, string>();
    for (const op of ops) {
      if (op.op !== "delete") validateRaw(op.element);
      if (op.op === "create" && op.client_id) {
        if (ids.has(op.client_id)) throw new AccessError(400, "DUPLICATE_CLIENT_ID");
        ids.set(op.client_id, randomUUID());
      }
    }
    const result = await this.tx(async (db) => {
      // Same serialization key as human sync; exact-version checks observe human ties.
      await db.query("SELECT pg_advisory_xact_lock(hashtextextended('whiteboard:' || $1,0))", [
        boardId,
      ]);
      const board = await this.board(db, projectId, boardId);
      await this.access.authorize(principal, projectId, "board.write", db, board.surface);
      if (board.surface !== "ai" || principal.kind !== "agent")
        throw new AccessError(403, "HUMAN_BOARD_READ_ONLY");
      let lastIndex =
        (
          await db.query<{ index: string }>(
            `SELECT index FROM whiteboard_elements WHERE board_id=$1 AND index IS NOT NULL ORDER BY index COLLATE "C" DESC LIMIT 1`,
            [boardId],
          )
        ).rows[0]?.index ?? null;
      const accepted: { op_index: number; id: string; version: number; client_id?: string }[] = [];
      const rejected: {
        op_index: number;
        id: string;
        reason: string;
        current: ReturnType<typeof element> | null;
        current_omitted?: true;
        read_current?: {
          tool: "read_ai_board";
          project_id: string;
          board_id: string;
          element_id: string;
        };
      }[] = [];
      let currentBytes = 0;
      const includedCurrent = new Set<string>();
      for (const [op_index, op] of ops.entries()) {
        const elementId =
          op.op === "create"
            ? op.client_id
              ? (ids.get(op.client_id) ?? randomUUID())
              : randomUUID()
            : op.element_id;
        const row = (
          await db.query<Row>(
            "SELECT * FROM whiteboard_elements WHERE board_id=$1 AND element_id=$2 FOR UPDATE",
            [boardId, elementId],
          )
        ).rows[0];
        const reject = (reason: string) => {
          const current = row ? element(row) : null;
          const size = current ? Buffer.byteLength(JSON.stringify(current)) : 0;
          if (current && (includedCurrent.has(elementId) || currentBytes + size > 256 * 1024)) {
            rejected.push({
              op_index,
              id: elementId,
              reason,
              current: null,
              current_omitted: true,
              read_current: {
                tool: "read_ai_board",
                project_id: projectId,
                board_id: boardId,
                element_id: elementId,
              },
            });
          } else {
            rejected.push({ op_index, id: elementId, reason, current });
            currentBytes += size;
            if (current) includedCurrent.add(elementId);
          }
        };
        if (op.op !== "create" && !row) {
          reject("NOT_FOUND");
          continue;
        }
        if (row?.author_kind === "human") {
          reject("HUMAN_AUTHORED_ELEMENT");
          continue;
        }
        if (op.base_version !== (row?.version ?? 0)) {
          reject("STALE_ELEMENT");
          continue;
        }
        const version = (row?.version ?? 0) + 1;
        if (version >= 2147483647) {
          reject("VERSION_LIMIT");
          continue;
        }
        let index = row?.index ?? null;
        if (!row) {
          try {
            index = generateKeyBetween(lastIndex, null);
          } catch {
            throw new AccessError(409, "INVALID_BOARD_INDEX");
          }
          if (index.length > 256) throw new AccessError(409, "INDEX_LIMIT");
        }
        let data = {
          type: "rectangle",
          x: 0,
          y: 0,
          width: 100,
          height: 100,
          angle: 0,
          strokeColor: "#1b1b1f",
          backgroundColor: "transparent",
          fillStyle: "solid",
          strokeWidth: 1,
          strokeStyle: "solid",
          roughness: 0,
          opacity: 100,
          groupIds: [],
          frameId: null,
          roundness: null,
          boundElements: null,
          link: null,
          locked: false,
          ...(row?.data ?? {}),
          ...(op.op === "delete" ? {} : references(op.element, ids)),
          id: elementId,
          version,
          versionNonce: randomInt(1, 2147483647),
          index,
          isDeleted: op.op === "delete" ? true : (row?.is_deleted ?? false),
          seed: row?.data.seed ?? randomInt(1, 2147483647),
          updated: Date.now(),
        } as WireElement;
        if (op.op === "delete" && row) {
          // A tombstone introduces no client scene data. Preserve valid human edits,
          // including legacy fields and elements above the stricter agent input cap.
          data = {
            ...row.data,
            id: elementId,
            type: data.type,
            version,
            versionNonce: data.versionNonce,
            index,
            isDeleted: true,
            updated: data.updated,
          };
        } else {
          if (data.type === "text")
            Object.assign(data, {
              fontSize: 20,
              fontFamily: 5,
              textAlign: "left",
              verticalAlign: "top",
              containerId: null,
              originalText: data.text ?? "",
              autoResize: true,
              lineHeight: 1.25,
              text: "",
              ...data,
            });
          if ((data.type === "arrow" || data.type === "line") && !("points" in data))
            Object.assign(data, {
              points: [
                [0, 0],
                [data.width, data.height],
              ],
              startBinding: null,
              endBinding: null,
              startArrowhead: null,
              endArrowhead: data.type === "arrow" ? "arrow" : null,
              elbowed: false,
            });
          if (op.op !== "delete" && "text" in op.element && !("originalText" in op.element))
            data.originalText = op.element.text;
          if (data.type === "freedraw")
            Object.assign(data, {
              pressures: [],
              simulatePressure: true,
              lastCommittedPoint: null,
              ...data,
            });
          const safe = renderedElement.safeParse(data);
          if (
            !safe.success ||
            elementProblem(data) ||
            Buffer.byteLength(JSON.stringify(data)) > 250000
          ) {
            reject("INVALID_ELEMENT");
            continue;
          }
          data = safe.data as WireElement;
        }
        const params = [
          boardId,
          elementId,
          version,
          data.versionNonce,
          index,
          data.isDeleted,
          JSON.stringify(data),
          principal.id,
        ];
        await db.query("SAVEPOINT agent_element");
        try {
          if (row)
            await db.query(
              `UPDATE whiteboard_elements SET version=$3,version_nonce=$4,index=$5,is_deleted=$6,data=$7,last_editor_kind='agent',last_editor_id=$8 WHERE board_id=$1 AND element_id=$2`,
              params,
            );
          else
            await db.query(
              `INSERT INTO whiteboard_elements(board_id,element_id,version,version_nonce,index,is_deleted,data,author_kind,author_id,last_editor_kind,last_editor_id) VALUES($1,$2,$3,$4,$5,$6,$7,'agent',$8,'agent',$8)`,
              params,
            );
          await db.query("RELEASE SAVEPOINT agent_element");
        } catch (error) {
          const code = (error as { code?: string }).code;
          if (code !== "23514" && !code?.startsWith("22")) throw error;
          await db.query("ROLLBACK TO SAVEPOINT agent_element");
          await db.query("RELEASE SAVEPOINT agent_element");
          reject("INVALID_ELEMENT");
          continue;
        }
        if (!row) lastIndex = index;
        accepted.push({
          op_index,
          id: elementId,
          version,
          ...(op.op === "create" && op.client_id ? { client_id: op.client_id } : {}),
        });
      }
      const seq = Number(
        (
          await db.query<{ seq: string }>("SELECT seq FROM whiteboard_seq WHERE board_id=$1", [
            boardId,
          ])
        ).rows[0]?.seq ?? 0,
      );
      return { accepted, rejected, seq };
    });
    if (result.accepted.length) await this.notifyChanged(boardId);
    return result;
  }
}
