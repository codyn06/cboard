import { describe, expect, it } from "vitest";
import {
  CLOSE,
  LIMITS,
  PROTOCOL_VERSION,
  decideAccept,
  encode,
  parseClientMessage,
  parseServerMessage,
  type ServerMessage,
  BoardList,
  FileUploadResult,
  boardFilePath,
  boardSocketPath,
  projectBoardsPath,
} from "@cboard/board-protocol";

const element = (id: string, version = 1, extra: Record<string, unknown> = {}) => ({
  id,
  type: "rectangle",
  version,
  versionNonce: 11,
  index: "a0",
  isDeleted: false,
  x: 1,
  y: 2,
  ...extra,
});
const raw = (m: unknown) => JSON.stringify(m);

describe("board protocol: client messages", () => {
  it("parses hello, ops, presence and ping", () => {
    expect(parseClientMessage(raw({ type: "hello", protocol: 1, lastSeq: null }))).toEqual({
      ok: true,
      message: { type: "hello", protocol: 1, lastSeq: null },
    });
    const ops = parseClientMessage(
      raw({ type: "ops", clientOpId: "c1", elements: [element("e1", 2, { customField: [1] })] }),
    );
    expect(ops.ok && ops.message.type === "ops" && ops.message.elements[0]).toMatchObject({
      id: "e1",
      version: 2,
      customField: [1],
    });
    expect(
      parseClientMessage(
        raw({ type: "presence", pointer: { x: 1, y: 2 }, selection: ["e1"], tool: "selection" }),
      ).ok,
    ).toBe(true);
    expect(parseClientMessage(raw({ type: "ping" })).ok).toBe(true);
  });

  it("closes with 4400 on malformed or unknown messages", () => {
    for (const bad of [
      "not json",
      raw({ type: "nope" }),
      raw({ type: "hello", protocol: 1, lastSeq: -1 }),
      raw({ type: "ops", clientOpId: "", elements: [] }),
      raw({ type: "ops", clientOpId: "c", elements: [{ id: "e", version: 1 }] }),
      raw({ type: "ops", clientOpId: "c", elements: [element("e", 0)] }),
      raw({ type: "ops", clientOpId: "c", elements: [element("", 1)] }),
    ])
      expect(parseClientMessage(bad)).toEqual({ ok: false, close: CLOSE.badRequest });
  });

  it("closes with 4400 on a protocol version mismatch", () => {
    expect(parseClientMessage(raw({ type: "hello", protocol: 99, lastSeq: 0 }))).toEqual({
      ok: false,
      close: CLOSE.badRequest,
    });
  });

  it("closes with 4413 on oversized messages, batches or elements", () => {
    const tooMany = Array.from({ length: LIMITS.maxElementsPerOps + 1 }, (_, i) =>
      element(`e${String(i)}`),
    );
    expect(parseClientMessage(raw({ type: "ops", clientOpId: "c", elements: tooMany }))).toEqual({
      ok: false,
      close: CLOSE.tooLarge,
    });
    const huge = element("e", 1, { text: "x".repeat(LIMITS.maxElementBytes) });
    expect(parseClientMessage(raw({ type: "ops", clientOpId: "c", elements: [huge] }))).toEqual({
      ok: false,
      close: CLOSE.tooLarge,
    });
    expect(parseClientMessage("x".repeat(LIMITS.maxMessageBytes + 1))).toEqual({
      ok: false,
      close: CLOSE.tooLarge,
    });
  });
});

describe("board protocol: server messages", () => {
  it("round-trips every server message kind", () => {
    const messages: ServerMessage[] = [
      {
        type: "snapshot",
        protocol: PROTOCOL_VERSION,
        boardId: "019a4000-0000-7000-8000-000000000011",
        surface: "human",
        mode: "edit",
        seq: 3,
        elements: [element("e1")],
        meta: { e1: { authorKind: "human", lastEditorKind: "agent", seq: 3 } },
      },
      { type: "delta", seq: 4, elements: [element("e1", 2)], meta: {} },
      {
        type: "ack",
        clientOpId: "c1",
        seq: 4,
        accepted: [
          { id: "e1", version: 2 },
          { id: "e2", version: 3, element: element("e2", 3) },
        ],
        rejected: [{ id: "e3", reason: "stale", current: element("e3", 9) }],
      },
      { type: "perm", mode: "read" },
      {
        type: "presence",
        peers: [{ connectionId: "k1", userId: null, pointer: null, selection: [], tool: null }],
      },
      { type: "pong" },
      { type: "error", code: "read_only", message: "read-only connection" },
    ];
    for (const m of messages)
      expect(parseServerMessage(encode(m))).toEqual({ ok: true, message: m });
  });

  it("rejects an unknown rejection reason", () => {
    expect(
      parseServerMessage(
        raw({
          type: "ack",
          clientOpId: "c",
          seq: 1,
          accepted: [],
          rejected: [{ id: "e", reason: "x", current: null }],
        }),
      ).ok,
    ).toBe(false);
  });
});

describe("board protocol: close codes and limits", () => {
  it("keeps permanent close codes in 4400–4499", () => {
    for (const code of Object.values(CLOSE)) {
      expect(code).toBeGreaterThanOrEqual(4400);
      expect(code).toBeLessThanOrEqual(4499);
    }
    expect(new Set(Object.values(CLOSE)).size).toBe(Object.values(CLOSE).length);
  });

  it("matches the database and owner limits", () => {
    expect(LIMITS.maxElementBytes).toBe(262144);
    expect(LIMITS.maxFileBytes).toBe(5 * 1024 * 1024);
    expect(LIMITS.projectFileQuotaBytes).toBe(50 * 1024 * 1024);
    expect(LIMITS.elementWarningCount).toBe(2000);
    expect(LIMITS.maxElementsPerOps).toBeGreaterThanOrEqual(50);
  });
});

describe("board protocol: accept rule (D-21, human wins exact ties)", () => {
  const stored = (version: number, versionNonce: number, lastEditorKind: "human" | "agent") => ({
    version,
    versionNonce,
    lastEditorKind,
  });
  it("accepts a new element and a higher version", () => {
    expect(decideAccept(null, { version: 1, versionNonce: 5 }, "human")).toBe("accept");
    expect(decideAccept(stored(2, 1, "agent"), { version: 3, versionNonce: 9 }, "human")).toBe(
      "accept",
    );
  });
  it("rejects a lower version as stale", () => {
    expect(decideAccept(stored(5, 1, "human"), { version: 4, versionNonce: 0 }, "human")).toBe(
      "stale",
    );
  });
  it("on an exact version tie a human write beats an agent write", () => {
    expect(decideAccept(stored(3, 1, "agent"), { version: 3, versionNonce: 9 }, "human")).toBe(
      "accept",
    );
    expect(decideAccept(stored(3, 9, "human"), { version: 3, versionNonce: 1 }, "agent")).toBe(
      "stale",
    );
  });
  it("same-kind ties are deterministic: lower versionNonce wins, identical is a no-op", () => {
    expect(decideAccept(stored(3, 9, "human"), { version: 3, versionNonce: 1 }, "human")).toBe(
      "accept",
    );
    expect(decideAccept(stored(3, 1, "human"), { version: 3, versionNonce: 9 }, "human")).toBe(
      "stale",
    );
    expect(decideAccept(stored(3, 4, "human"), { version: 3, versionNonce: 4 }, "human")).toBe(
      "duplicate",
    );
  });
});

describe("board protocol: HTTP shapes", () => {
  it("validates board lists and upload results", () => {
    expect(
      BoardList.safeParse({
        projectId: "p",
        boards: [
          {
            id: "b",
            projectId: "p",
            surface: "ai",
            name: "AI board",
            sourceBoardIds: ["h"],
            mode: "edit",
          },
        ],
      }).success,
    ).toBe(true);
    expect(
      FileUploadResult.safeParse({
        sha256: "a".repeat(64),
        mime: "image/svg+xml",
        byteSize: 1,
        existed: false,
      }).success,
    ).toBe(false);
    expect(boardFilePath("b 1", "f")).toBe("/v1/boards/b%201/files/f");
    expect(boardSocketPath("b")).toBe("/ws/boards/b");
    expect(projectBoardsPath("p")).toBe("/v1/projects/p/boards");
  });
});
