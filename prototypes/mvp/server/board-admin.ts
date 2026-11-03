import type { Board, Principal, Surface } from "../shared/types";
import { HttpError } from "./errors";
import { can } from "./policy";
import { newId, type Store } from "./store";

// Board lifecycle: list / create / rename / archive. Every rule is enforced here (and in policy),
// never only in the UI. Element-level rules (what agents may touch on a board) live in boards.ts.

const MAX_NAME = 60;
const MAX_BOARDS = 40;
const MAX_SOURCES = 10;

export interface BoardInput {
  surface?: unknown;
  name?: unknown;
  sourceBoardIds?: unknown;
}

export interface BoardPatch {
  name?: unknown;
  archived?: unknown;
  sourceBoardIds?: unknown;
}

function must(
  store: Store,
  principal: Principal,
  action: "board.read" | "board.manage",
  projectId: string,
  surface?: Surface,
): void {
  const d = can(store, principal, action, surface ? { projectId, surface } : { projectId });
  if (!d.allow) throw new HttpError(d.status, d.code, d.message);
}

function cleanName(v: unknown): string {
  if (typeof v !== "string") throw new HttpError(400, "SCHEMA", "name is required.");
  const name = v.trim().replace(/\s+/g, " ");
  if (!name) throw new HttpError(400, "SCHEMA", "name is required.");
  if (name.length > MAX_NAME)
    throw new HttpError(400, "SCHEMA", `name must be at most ${String(MAX_NAME)} characters.`);
  return name;
}

/** Source ids must be existing, non-archived HUMAN boards of the same project. */
function cleanSources(store: Store, projectId: string, v: unknown): string[] {
  if (!Array.isArray(v) || v.some((x) => typeof x !== "string")) {
    throw new HttpError(400, "SCHEMA", "sourceBoardIds must be an array of board ids.");
  }
  const ids = [...new Set(v as string[])];
  if (ids.length > MAX_SOURCES)
    throw new HttpError(400, "SCHEMA", `At most ${String(MAX_SOURCES)} source boards.`);
  for (const id of ids) {
    const b = store.getBoard(id);
    if (b?.projectId !== projectId)
      throw new HttpError(404, "NOT_FOUND", `Source board ${id} not found in this project.`);
    if (b.surface !== "human")
      throw new HttpError(
        400,
        "SCHEMA",
        `Source board ${id} is not a human board; AI boards are built from human boards.`,
      );
    if (b.archived) throw new HttpError(400, "SCHEMA", `Source board ${id} is archived.`);
  }
  return ids;
}

export function listBoards(
  store: Store,
  principal: Principal,
  projectId: string,
  includeArchived = false,
): Board[] {
  must(store, principal, "board.read", projectId);
  return store.boardsOf(projectId).filter((b) => includeArchived || !b.archived);
}

export function createBoard(
  store: Store,
  principal: Principal,
  projectId: string,
  input: BoardInput,
): Board {
  must(store, principal, "board.read", projectId);
  const surface = input.surface;
  if (surface !== "human" && surface !== "ai")
    throw new HttpError(400, "SCHEMA", "surface must be human or ai.");
  must(store, principal, "board.manage", projectId, surface);
  if (principal.kind === "anonymous")
    throw new HttpError(401, "AUTH_REQUIRED", "Log in to manage boards.");
  const createdBy: Board["createdBy"] =
    principal.kind === "agent"
      ? { kind: "agent", id: principal.tokenId }
      : { kind: "human", id: principal.userId };
  const name = cleanName(input.name);
  if (store.boardsOf(projectId).length >= MAX_BOARDS)
    throw new HttpError(409, "TOO_MANY_BOARDS", "Too many boards in this project.");

  let sources: string[] | undefined;
  if (surface === "ai") {
    if (
      principal.kind === "agent" &&
      (input.sourceBoardIds === undefined ||
        (Array.isArray(input.sourceBoardIds) && input.sourceBoardIds.length === 0))
    ) {
      throw new HttpError(
        400,
        "SCHEMA",
        "sourceBoardIds is required: list the human board(s) this AI board is built from.",
      );
    }
    sources = cleanSources(store, projectId, input.sourceBoardIds ?? []);
  } else if (
    input.sourceBoardIds !== undefined &&
    !(Array.isArray(input.sourceBoardIds) && input.sourceBoardIds.length === 0)
  ) {
    throw new HttpError(400, "SCHEMA", "Only AI boards have sourceBoardIds.");
  }

  const board: Board = {
    id: newId(surface === "human" ? "board_h" : "board_a"),
    projectId,
    surface,
    name,
    archived: false,
    createdBy,
    createdAt: new Date().toISOString(),
  };
  if (sources) board.sourceBoardIds = sources;
  store.state.boards[board.id] = board;
  store.save();
  store.log("board.create", { boardId: board.id, surface, by: principal.kind });
  return board;
}

export function updateBoard(
  store: Store,
  principal: Principal,
  boardId: string,
  patch: BoardPatch,
): Board {
  const board = store.getBoard(boardId);
  if (!board) throw new HttpError(404, "NOT_FOUND", "Not found.");
  must(store, principal, "board.read", board.projectId);
  must(store, principal, "board.manage", board.projectId, board.surface);
  if (principal.kind === "anonymous")
    throw new HttpError(401, "AUTH_REQUIRED", "Log in to manage boards.");

  if (principal.kind === "agent") {
    if (patch.archived !== undefined)
      throw new HttpError(403, "FORBIDDEN", "Agents can never archive boards.");
    if (patch.sourceBoardIds !== undefined)
      throw new HttpError(
        403,
        "FORBIDDEN",
        "Agents set sourceBoardIds only when creating a board.",
      );
    if (board.createdBy.kind !== "agent" || board.createdBy.id !== principal.tokenId) {
      throw new HttpError(403, "FORBIDDEN", "Agents may rename only AI boards they created.");
    }
  }
  if (
    patch.name === undefined &&
    patch.archived === undefined &&
    patch.sourceBoardIds === undefined
  ) {
    throw new HttpError(
      400,
      "SCHEMA",
      "Nothing to change: provide name, archived or sourceBoardIds.",
    );
  }

  const next: Board = { ...board };
  if (patch.name !== undefined) next.name = cleanName(patch.name);
  if (patch.archived !== undefined) {
    if (typeof patch.archived !== "boolean")
      throw new HttpError(400, "SCHEMA", "archived must be a boolean.");
    if (patch.archived && board.surface === "human" && !board.archived) {
      const others = store
        .boardsOf(board.projectId)
        .filter((b) => b.surface === "human" && !b.archived && b.id !== board.id);
      if (others.length === 0)
        throw new HttpError(
          409,
          "LAST_HUMAN_BOARD",
          "Cannot archive the last human board of a project.",
        );
    }
    next.archived = patch.archived;
  }
  if (patch.sourceBoardIds !== undefined) {
    if (board.surface !== "ai")
      throw new HttpError(400, "SCHEMA", "Only AI boards have sourceBoardIds.");
    next.sourceBoardIds = cleanSources(store, board.projectId, patch.sourceBoardIds);
  }
  store.state.boards[board.id] = next;
  store.save();
  store.log("board.update", { boardId, by: principal.kind });
  return next;
}
