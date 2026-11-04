import { createHash } from "node:crypto";
import {
  BoardList,
  FileUploadResult,
  LIMITS,
  boardFilePath,
  projectBoardsPath,
} from "@cboard/board-protocol";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import {
  CSRF_HEADER,
  seedProject,
  startBoardServer,
  type BoardServer,
  type Fixture,
} from "./board-helpers.js";
import { World } from "./harness.js";

let w: World;
let s: BoardServer;
let f: Fixture;
let pub: Fixture;
beforeAll(async () => {
  w = await World.create();
  s = await startBoardServer(w);
  f = await seedProject(w, "private", { owner: "owner", editor: "editor", viewer: "viewer" });
  pub = await seedProject(w, "public", { owner: "owner" });
});
afterAll(async () => {
  await s.close();
  await w.close();
});

const sha = (bytes: Buffer) => createHash("sha256").update(bytes).digest("hex");
const png = (n: number) =>
  Buffer.concat([Buffer.from("\x89PNG\r\n\x1a\n", "binary"), Buffer.from(String(n))]);

function as(user: string | null) {
  const login = user ? s.login(user) : null;
  return (path: string, init: RequestInit & { csrf?: boolean } = {}) => {
    const headers = new Headers(init.headers);
    if (login) headers.set("cookie", login.cookie);
    if (login && init.csrf !== false && init.method === "PUT") headers.set(CSRF_HEADER, login.csrf);
    if (!headers.has("origin") && init.method === "PUT") headers.set("origin", s.origin);
    return fetch(s.origin + path, { ...init, headers });
  };
}

function put(
  user: string | null,
  boardId: string,
  bytes: Buffer,
  options: { hash?: string; type?: string; csrf?: boolean; origin?: string } = {},
) {
  return as(user)(boardFilePath(boardId, options.hash ?? sha(bytes)), {
    method: "PUT",
    body: new Uint8Array(bytes),
    headers: {
      "content-type": options.type ?? "image/png",
      ...(options.origin ? { origin: options.origin } : {}),
    },
    ...(options.csrf === false ? { csrf: false } : {}),
  });
}

describe("GET /v1/projects/{id}/boards", () => {
  it("lists non-archived boards with the caller's mode", async () => {
    const extra = (
      await w.owner.query<{ id: string }>(
        `INSERT INTO whiteboards(id,project_id,surface,name,created_by,created_by_kind,source_board_ids,archived)
         VALUES(gen_random_uuid(),$1,'ai','Archived AI',$2,'human',NULL,true) RETURNING id`,
        [f.projectId, f.users["owner"]],
      )
    ).rows[0];
    const res = await as(f.users["editor"] ?? null)(projectBoardsPath(f.projectId));
    expect(res.status).toBe(200);
    expect(res.headers.get("cache-control")).toBe("no-store");
    const list = BoardList.parse(await res.json());
    expect(list.projectId).toBe(f.projectId);
    expect(list.boards.map((b) => b.id).sort()).toEqual([f.human, f.ai].sort());
    expect(list.boards.map((b) => b.id)).not.toContain(extra?.id);
    expect(list.boards.every((b) => b.mode === "edit")).toBe(true);
    expect(list.boards.find((b) => b.id === f.human)).toMatchObject({
      surface: "human",
      sourceBoardIds: null,
    });

    const viewer = BoardList.parse(
      await (await as(f.users["viewer"] ?? null)(projectBoardsPath(f.projectId))).json(),
    );
    expect(viewer.boards.every((b) => b.mode === "read")).toBe(true);
  });

  it("serves anonymous callers public projects only", async () => {
    const anon = await as(null)(projectBoardsPath(pub.projectId));
    expect(anon.status).toBe(200);
    expect(BoardList.parse(await anon.json()).boards.every((b) => b.mode === "read")).toBe(true);
    expect((await as(null)(projectBoardsPath(f.projectId))).status).toBe(401);
    expect((await as(pub.users["owner"] ?? null)(projectBoardsPath(f.projectId))).status).toBe(404);
    expect((await as(null)(projectBoardsPath("not-a-uuid"))).status).toBe(401);
    expect(
      (await as(f.users["owner"] ?? null)(projectBoardsPath(f.projectId), { method: "POST" }))
        .status,
    ).toBe(405);
  });
});

describe("board files", () => {
  it("stores, deduplicates and serves an image", async () => {
    const bytes = png(1);
    const created = await put(f.users["editor"] ?? null, f.human, bytes);
    expect(created.status).toBe(201);
    expect(FileUploadResult.parse(await created.json())).toEqual({
      sha256: sha(bytes),
      mime: "image/png",
      byteSize: bytes.length,
      existed: false,
    });
    const again = await put(f.users["owner"] ?? null, f.human, bytes);
    expect(again.status).toBe(200);
    expect(FileUploadResult.parse(await again.json()).existed).toBe(true);

    const got = await as(f.users["viewer"] ?? null)(boardFilePath(f.human, sha(bytes)));
    expect(got.status).toBe(200);
    expect(got.headers.get("content-type")).toBe("image/png");
    expect(got.headers.get("x-content-type-options")).toBe("nosniff");
    expect(got.headers.get("content-security-policy")).toBe("default-src 'none'; sandbox");
    expect(got.headers.get("cache-control")).toBe("private, max-age=31536000, immutable");
    expect(Buffer.from(await got.arrayBuffer())).toEqual(bytes);

    const row = await w.owner.query(
      "SELECT author_kind, created_by FROM whiteboard_files WHERE board_id=$1 AND sha256=$2",
      [f.human, sha(bytes)],
    );
    expect(row.rows[0]).toEqual({ author_kind: "human", created_by: f.users["editor"] });
  });

  it("rejects bad hashes (400), types (415) and sizes (413)", async () => {
    const editor = f.users["editor"] ?? null;
    expect((await put(editor, f.human, png(2), { hash: sha(png(3)) })).status).toBe(400);
    expect((await put(editor, f.human, png(2), { hash: "XYZ" })).status).toBe(400);
    expect(
      (await put(editor, f.human, Buffer.alloc(0), { hash: sha(Buffer.alloc(0)) })).status,
    ).toBe(400);
    expect((await put(editor, f.human, png(2), { type: "image/svg+xml" })).status).toBe(415);
    expect((await put(editor, f.human, png(2), { type: "text/html" })).status).toBe(415);
    const big = Buffer.alloc(LIMITS.maxFileBytes + 1, 7);
    expect((await put(editor, f.human, big)).status).toBe(413);
  });

  it("maps the project quota to 413", async () => {
    const q = await seedProject(w, "private", { owner: "owner" });
    // 10 x 5 MiB generated server-side fills the 50 MiB project quota.
    await w.owner.query(
      `INSERT INTO whiteboard_files(board_id,sha256,mime,byte_size,data,created_by,author_kind)
       SELECT $1, encode(sha256(d),'hex'), 'image/png', $3, d, $2, 'human'
       FROM (SELECT convert_to(repeat(chr(65+i), $3), 'UTF8') AS d FROM generate_series(0,9) i) x`,
      [q.human, q.users["owner"], LIMITS.maxFileBytes],
    );
    const res = await put(q.users["owner"] ?? null, q.ai, png(9));
    expect(res.status).toBe(413);
    expect(await res.json()).toMatchObject({ error: { code: "QUOTA_EXCEEDED" } });
  });

  it("enforces permissions, CSRF and origin", async () => {
    const bytes = png(4);
    expect((await put(null, f.human, bytes)).status).toBe(401);
    expect((await put(f.users["viewer"] ?? null, f.human, bytes)).status).toBe(403);
    expect((await put(pub.users["owner"] ?? null, f.human, bytes)).status).toBe(404);
    expect((await put(f.users["editor"] ?? null, f.human, bytes, { csrf: false })).status).toBe(
      403,
    );
    expect(
      (await put(f.users["editor"] ?? null, f.human, bytes, { origin: "http://evil.test" })).status,
    ).toBe(403);
    // Anonymous readers cannot write public boards either.
    expect((await put(null, pub.human, bytes)).status).toBe(401);
    expect(
      await w.owner.query("SELECT 1 FROM whiteboard_files WHERE sha256=$1", [sha(bytes)]),
    ).toMatchObject({ rowCount: 0 });

    const stored = png(5);
    expect((await put(f.users["editor"] ?? null, f.human, stored)).status).toBe(201);
    expect((await as(null)(boardFilePath(f.human, sha(stored)))).status).toBe(401);
    expect((await as(pub.users["owner"] ?? null)(boardFilePath(f.human, sha(stored)))).status).toBe(
      404,
    );
    expect((await as(f.users["viewer"] ?? null)(boardFilePath(f.ai, sha(stored)))).status).toBe(
      404,
    );
    expect(
      (
        await as(f.users["viewer"] ?? null)(boardFilePath(f.human, sha(stored)), {
          headers: { "sec-fetch-site": "cross-site" },
        })
      ).status,
    ).toBe(403);
  });

  it("serves public board files to anonymous readers", async () => {
    const bytes = png(6);
    expect((await put(pub.users["owner"] ?? null, pub.human, bytes)).status).toBe(201);
    const got = await as(null)(boardFilePath(pub.human, sha(bytes)));
    expect(got.status).toBe(200);
    expect(Buffer.from(await got.arrayBuffer())).toEqual(bytes);
  });
});
