import { createHash } from "node:crypto";
import { newId } from "@cboard/contracts";
import type pg from "pg";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { World } from "./harness.js";

// Migration 007: whiteboards. The owner pool is the trusted migration owner; the runtime
// pool is the HTTP runtime role. Every guard here is a DB-layer backstop for the
// human-board rule (agents never write human boards) and for D-19/D-20/D-22.
let w: World;
beforeAll(async () => {
  w = await World.create();
});
afterAll(async () => {
  await w.close();
});

interface Board {
  id: string;
  surface: "human" | "ai";
  name: string;
  archived: boolean;
}

async function project(): Promise<{ id: string; owner: string; human: Board; ai: Board }> {
  const id = newId(),
    owner = newId();
  await w.owner.query("INSERT INTO projects VALUES($1,'board test','private',$2)", [id, owner]);
  const { rows } = await w.owner.query<Board>(
    "SELECT id,surface,name,archived FROM whiteboards WHERE project_id=$1 ORDER BY surface DESC",
    [id],
  );
  const human = rows.find((b) => b.surface === "human");
  const ai = rows.find((b) => b.surface === "ai");
  if (!human || !ai) throw new Error("default boards missing");
  return { id, owner, human, ai };
}

async function board(
  projectId: string,
  surface: "human" | "ai",
  kind: "human" | "agent" = "human",
  sources: string[] | null = null,
  pool: pg.Pool = w.owner,
): Promise<string> {
  const id = newId();
  await pool.query(
    `INSERT INTO whiteboards(id,project_id,surface,name,created_by,created_by_kind,source_board_ids)
     VALUES($1,$2,$3,'extra',$4,$5,$6)`,
    [id, projectId, surface, newId(), kind, sources],
  );
  return id;
}

interface ElementInput {
  board: string;
  element?: string;
  kind: "human" | "agent";
  author?: string;
  version?: number;
  seq?: number;
}

async function insertElement(pool: pg.Pool, e: ElementInput): Promise<string> {
  const element = e.element ?? newId();
  await pool.query(
    `INSERT INTO whiteboard_elements(board_id,element_id,version,version_nonce,index,is_deleted,data,
       author_kind,author_id,derived_from,seq)
     VALUES($1,$2,$3,7,'a0',false,$4,$5,$6,NULL,$7)`,
    [
      e.board,
      element,
      e.version ?? 1,
      { type: "rectangle", id: element },
      e.kind,
      e.author ?? newId(),
      e.seq ?? null,
    ],
  );
  return element;
}

async function updateElement(
  pool: pg.Pool,
  boardId: string,
  element: string,
  kind: "human" | "agent",
  version: number,
): Promise<void> {
  await pool.query(
    `UPDATE whiteboard_elements SET version=$3, version_nonce=8, last_editor_kind=$4,
       last_editor_id=$5, data=$6 WHERE board_id=$1 AND element_id=$2`,
    [boardId, element, version, kind, newId(), { type: "rectangle", id: element, x: version }],
  );
}

const row = async (boardId: string, element: string) =>
  (
    await w.owner.query("SELECT * FROM whiteboard_elements WHERE board_id=$1 AND element_id=$2", [
      boardId,
      element,
    ])
  ).rows[0] as Record<string, unknown>;

const png = (fill: number, size = 64) => {
  const data = Buffer.alloc(size, fill);
  return { data, sha: createHash("sha256").update(data).digest("hex") };
};

async function insertFile(
  pool: pg.Pool,
  boardId: string,
  kind: "human" | "agent",
  file: { data: Buffer; sha: string },
  mime = "image/png",
  size = file.data.length,
): Promise<void> {
  await pool.query(
    `INSERT INTO whiteboard_files(board_id,sha256,mime,byte_size,data,created_by,author_kind)
     VALUES($1,$2,$3,$4,$5,$6,$7)`,
    [boardId, file.sha, mime, size, file.data, newId(), kind],
  );
}

describe("whiteboards: boards (D-19, D-22)", () => {
  it("creates one human and one AI board with seq rows for each new project", async () => {
    const p = await project();
    expect(p.human.archived).toBe(false);
    expect(p.ai.archived).toBe(false);
    const { rows } = await w.owner.query(
      "SELECT board_id, seq FROM whiteboard_seq WHERE board_id = ANY($1)",
      [[p.human.id, p.ai.id]],
    );
    expect(rows.map((r: { seq: string }) => Number(r.seq))).toEqual([0, 0]);
  });

  it("runtime cannot UPDATE surface; owner change is rejected by trigger", async () => {
    const p = await project();
    await expect(
      w.runtimePool.query("UPDATE whiteboards SET surface='ai' WHERE id=$1", [p.human.id]),
    ).rejects.toMatchObject({ code: "42501" });
    await expect(
      w.owner.query("UPDATE whiteboards SET surface='ai' WHERE id=$1", [p.human.id]),
    ).rejects.toThrow(/immutable/);
    await expect(
      w.owner.query("UPDATE whiteboards SET project_id=$2 WHERE id=$1", [p.human.id, newId()]),
    ).rejects.toThrow();
  });

  it("runtime may rename and archive but never delete boards", async () => {
    const p = await project();
    await w.runtimePool.query("UPDATE whiteboards SET name='renamed' WHERE id=$1", [p.ai.id]);
    await w.runtimePool.query("UPDATE whiteboards SET archived=true WHERE id=$1", [p.ai.id]);
    await expect(
      w.runtimePool.query("DELETE FROM whiteboards WHERE id=$1", [p.ai.id]),
    ).rejects.toMatchObject({ code: "42501" });
  });

  it("keeps at least one non-archived human board per project", async () => {
    const p = await project();
    await expect(
      w.runtimePool.query("UPDATE whiteboards SET archived=true WHERE id=$1", [p.human.id]),
    ).rejects.toThrow(/non-archived human board/);
    await board(p.id, "human");
    await w.runtimePool.query("UPDATE whiteboards SET archived=true WHERE id=$1", [p.human.id]);
  });

  it("an agent may create only AI boards", async () => {
    const p = await project();
    await expect(board(p.id, "human", "agent", null, w.runtimePool)).rejects.toThrow(
      /agent.*human board/,
    );
    await board(p.id, "ai", "agent", null, w.runtimePool);
  });

  it("source_board_ids only on AI boards and only naming human boards of the same project", async () => {
    const p = await project();
    const other = await project();
    await board(p.id, "ai", "agent", [p.human.id], w.runtimePool);
    await board(p.id, "ai", "agent", null, w.runtimePool);
    await expect(board(p.id, "human", "human", [p.human.id])).rejects.toThrow();
    await expect(board(p.id, "ai", "agent", [p.ai.id])).rejects.toThrow(/source board/);
    await expect(board(p.id, "ai", "agent", [other.human.id])).rejects.toThrow(/source board/);
    await expect(
      w.runtimePool.query("UPDATE whiteboards SET source_board_ids=$2 WHERE id=$1", [
        p.ai.id,
        [newId()],
      ]),
    ).rejects.toThrow(/source board/);
  });
});

describe("whiteboards: elements", () => {
  it("rejects agent-authored inserts and agent edits on a human board", async () => {
    const p = await project();
    await expect(
      insertElement(w.runtimePool, { board: p.human.id, kind: "agent" }),
    ).rejects.toThrow(/agents cannot write human board/);
    const human = await insertElement(w.runtimePool, { board: p.human.id, kind: "human" });
    await expect(updateElement(w.runtimePool, p.human.id, human, "agent", 2)).rejects.toThrow(
      /agents cannot write human board/,
    );
    await expect(updateElement(w.owner, p.human.id, human, "agent", 2)).rejects.toThrow(
      /agents cannot write human board/,
    );
  });

  it("accepts agent writes on an AI board, including its own element after a human edit (D-20)", async () => {
    const p = await project();
    const el = await insertElement(w.runtimePool, { board: p.ai.id, kind: "agent" });
    await updateElement(w.runtimePool, p.ai.id, el, "human", 2);
    expect((await row(p.ai.id, el)).last_human_edit_at).not.toBeNull();
    await updateElement(w.runtimePool, p.ai.id, el, "agent", 3);
    const r = await row(p.ai.id, el);
    expect(r.author_kind).toBe("agent");
    expect(r.last_editor_kind).toBe("agent");
  });

  it("rejects agent edits of human-created elements on an AI board (D-20)", async () => {
    const p = await project();
    const el = await insertElement(w.runtimePool, { board: p.ai.id, kind: "human" });
    await expect(updateElement(w.runtimePool, p.ai.id, el, "agent", 2)).rejects.toThrow(
      /human-created element/,
    );
  });

  it("assigns seq server-side, monotonic per board", async () => {
    const p = await project();
    const a = await insertElement(w.runtimePool, { board: p.ai.id, kind: "human", seq: 999 });
    const b = await insertElement(w.runtimePool, { board: p.ai.id, kind: "human" });
    await updateElement(w.runtimePool, p.ai.id, a, "human", 2);
    expect(Number((await row(p.ai.id, b)).seq)).toBe(2);
    expect(Number((await row(p.ai.id, a)).seq)).toBe(3);
    const seq = await w.owner.query<{ seq: string }>(
      "SELECT seq FROM whiteboard_seq WHERE board_id=$1",
      [p.ai.id],
    );
    expect(Number(seq.rows[0]?.seq)).toBe(3);
    const otherBoard = await insertElement(w.runtimePool, { board: p.human.id, kind: "human" });
    expect(Number((await row(p.human.id, otherBoard)).seq)).toBe(1);
  });

  it("requires version to increase and keeps creator columns immutable", async () => {
    const p = await project();
    const el = await insertElement(w.runtimePool, { board: p.ai.id, kind: "human", version: 5 });
    await expect(updateElement(w.runtimePool, p.ai.id, el, "human", 5)).rejects.toThrow(
      /version must increase/,
    );
    await expect(
      w.runtimePool.query(
        "UPDATE whiteboard_elements SET version=6, author_kind='agent' WHERE board_id=$1 AND element_id=$2",
        [p.ai.id, el],
      ),
    ).rejects.toThrow(/immutable/);
    await expect(
      w.runtimePool.query(
        "UPDATE whiteboard_elements SET version=6, board_id=$3 WHERE board_id=$1 AND element_id=$2",
        [p.ai.id, el, p.human.id],
      ),
    ).rejects.toThrow(/immutable/);
  });

  it("keeps a nullable fractional index and bound-text data unchanged", async () => {
    const p = await project();
    const el = newId();
    const data = { type: "text", id: el, containerId: "shape-1", text: "label" };
    await w.runtimePool.query(
      `INSERT INTO whiteboard_elements(board_id,element_id,version,version_nonce,index,is_deleted,data,
         author_kind,author_id) VALUES($1,$2,1,1,NULL,false,$3,'agent',$4)`,
      [p.ai.id, el, data, newId()],
    );
    const r = await row(p.ai.id, el);
    expect(r.index).toBeNull();
    expect(r.data).toEqual(data);
  });

  it("runtime cannot DELETE elements (tombstones only)", async () => {
    const p = await project();
    const el = await insertElement(w.runtimePool, { board: p.ai.id, kind: "human" });
    await expect(
      w.runtimePool.query("DELETE FROM whiteboard_elements WHERE board_id=$1", [p.ai.id]),
    ).rejects.toMatchObject({ code: "42501" });
    await w.runtimePool.query(
      "UPDATE whiteboard_elements SET version=2,is_deleted=true,last_editor_kind='human',last_editor_id=$3 WHERE board_id=$1 AND element_id=$2",
      [p.ai.id, el, newId()],
    );
    expect((await row(p.ai.id, el)).is_deleted).toBe(true);
  });
});

describe("whiteboards: element log", () => {
  it("records one immutable row per accepted write, invisible to runtime", async () => {
    const p = await project();
    const el = await insertElement(w.runtimePool, { board: p.ai.id, kind: "agent" });
    await updateElement(w.runtimePool, p.ai.id, el, "human", 2);
    await expect(updateElement(w.runtimePool, p.ai.id, el, "human", 2)).rejects.toThrow();
    const log = await w.owner.query(
      "SELECT seq, version, editor_kind FROM whiteboard_element_log WHERE board_id=$1 AND element_id=$2 ORDER BY seq",
      [p.ai.id, el],
    );
    expect(
      log.rows.map((r: { seq: string; version: number; editor_kind: string }) => [
        Number(r.seq),
        r.version,
        r.editor_kind,
      ]),
    ).toEqual([
      [1, 1, "agent"],
      [2, 2, "human"],
    ]);
    await expect(
      w.runtimePool.query("SELECT 1 FROM whiteboard_element_log LIMIT 1"),
    ).rejects.toMatchObject({ code: "42501" });
    await expect(
      w.owner.query("UPDATE whiteboard_element_log SET version=9 WHERE board_id=$1", [p.ai.id]),
    ).rejects.toThrow();
    await expect(
      w.owner.query("DELETE FROM whiteboard_element_log WHERE board_id=$1", [p.ai.id]),
    ).rejects.toThrow();
  });
});

describe("whiteboards: files (bounded uploads)", () => {
  it("rejects agent uploads to a human board and accepts them on an AI board", async () => {
    const p = await project();
    await expect(insertFile(w.runtimePool, p.human.id, "agent", png(1))).rejects.toThrow(
      /agents cannot write human board/,
    );
    await insertFile(w.runtimePool, p.ai.id, "agent", png(1));
    await insertFile(w.runtimePool, p.human.id, "human", png(2));
  });

  it("enforces type, size and content-hash limits and immutability", async () => {
    const p = await project();
    await expect(
      insertFile(w.runtimePool, p.ai.id, "human", png(3), "image/svg+xml"),
    ).rejects.toThrow();
    const wrong = png(4);
    await expect(
      insertFile(w.runtimePool, p.ai.id, "human", { data: wrong.data, sha: png(5).sha }),
    ).rejects.toThrow();
    await expect(
      insertFile(w.runtimePool, p.ai.id, "human", png(6), "image/png", 63),
    ).rejects.toThrow();
    await expect(
      insertFile(w.runtimePool, p.ai.id, "human", png(7, 5 * 1024 * 1024 + 1)),
    ).rejects.toThrow();
    await insertFile(w.runtimePool, p.ai.id, "human", png(8));
    await expect(
      w.owner.query("UPDATE whiteboard_files SET mime='image/gif' WHERE board_id=$1", [p.ai.id]),
    ).rejects.toThrow();
    await expect(
      w.runtimePool.query("DELETE FROM whiteboard_files WHERE board_id=$1", [p.ai.id]),
    ).rejects.toMatchObject({ code: "42501" });
  });

  it("caps total upload bytes per project at 50 MB", async () => {
    const p = await project();
    const max = 5 * 1024 * 1024;
    for (let i = 0; i < 10; i++) {
      await insertFile(w.owner, i % 2 ? p.ai.id : p.human.id, "human", png(10 + i, max));
    }
    await expect(insertFile(w.runtimePool, p.ai.id, "human", png(99, 1))).rejects.toThrow(
      /project upload quota/,
    );
  });
});
