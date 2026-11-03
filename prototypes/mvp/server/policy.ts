import type { Principal, Role, Scope, Surface } from "../shared/types";
import type { Store } from "./store";

/** One policy decision point shared by HTTP, WebSocket and (later) MCP. */

export type Action =
  | "project.read"
  | "board.read"
  | "board.write"
  | "board.manage"
  | "graph.read"
  | "graph.read_context"
  | "graph.write"
  | "graph.contribute"
  | "view.read"
  | "project.share";

export interface Resource {
  projectId: string;
  surface?: Surface;
  /** board.write only: writes to an archived board are refused. */
  archived?: boolean;
}

export type Decision =
  { allow: true } | { allow: false; status: 401 | 403 | 404; code: string; message: string };

export interface Capabilities {
  visible: boolean;
  tokenInvalid: boolean;
  role: Role | null;
  readContext: boolean;
  writeHuman: boolean;
  writeAi: boolean;
  contribute: boolean;
  share: boolean;
}

const ROLE_RANK: Record<Role, number> = { viewer: 1, editor: 2, admin: 3, owner: 4 };

export function roleAtLeast(role: Role | null, min: Role): boolean {
  return role !== null && ROLE_RANK[role] >= ROLE_RANK[min];
}

const NONE: Capabilities = {
  visible: false,
  tokenInvalid: false,
  role: null,
  readContext: false,
  writeHuman: false,
  writeAi: false,
  contribute: false,
  share: false,
};

export function capabilities(store: Store, principal: Principal, projectId: string): Capabilities {
  const project = store.getProject(projectId);
  if (!project) return NONE;
  const isPublic = project.visibility === "public";

  if (principal.kind === "anonymous") {
    return isPublic ? { ...NONE, visible: true } : NONE;
  }

  if (principal.kind === "human") {
    const role = store.getMember(projectId, principal.userId)?.role ?? null;
    if (!role && !isPublic) return NONE;
    return {
      visible: true,
      tokenInvalid: false,
      role,
      readContext: role !== null,
      writeHuman: roleAtLeast(role, "editor"),
      writeAi: roleAtLeast(role, "editor"),
      contribute: false,
      share: roleAtLeast(role, "admin"),
    };
  }

  // Agent: effective rights = min(token scopes, delegating user's current role).
  const token = store.getToken(principal.tokenId);
  if (!token || token.revokedAt) return { ...NONE, tokenInvalid: true };
  if (token.projectId !== projectId) return NONE;
  const role = store.getMember(projectId, token.userId)?.role ?? null;
  if (!role && !isPublic) return NONE;
  const scopes: Scope[] = token.scopes;
  return {
    visible: true,
    tokenInvalid: false,
    role,
    readContext: role !== null,
    writeHuman: false, // agents can NEVER write the human board
    writeAi: scopes.includes("write_ai_board") && roleAtLeast(role, "editor"),
    contribute: scopes.includes("contribute") && roleAtLeast(role, "viewer"),
    share: false, // agents never change sharing
  };
}

const NOT_FOUND: Decision = { allow: false, status: 404, code: "NOT_FOUND", message: "Not found." };

export function can(
  store: Store,
  principal: Principal,
  action: Action,
  resource: Resource,
): Decision {
  const caps = capabilities(store, principal, resource.projectId);
  if (caps.tokenInvalid) {
    return {
      allow: false,
      status: 401,
      code: "TOKEN_REVOKED",
      message: "Agent token is revoked or unknown.",
    };
  }
  if (!caps.visible) return NOT_FOUND;

  const deny = (status: 401 | 403, code: string, message: string): Decision => ({
    allow: false,
    status,
    code,
    message,
  });

  switch (action) {
    case "project.read":
    case "board.read":
    case "graph.read":
    case "view.read":
      return { allow: true };
    case "graph.read_context":
      return caps.readContext
        ? { allow: true }
        : deny(403, "FORBIDDEN", "Project context is private.");
    case "board.manage": {
      // Create/rename (and, for humans, archive) boards. Agents: AI boards only, enforced further in board-admin.
      if (principal.kind === "agent") {
        if (resource.surface === "human") {
          return deny(
            403,
            "HUMAN_BOARD_READ_ONLY",
            "Agents can never create or change human boards.",
          );
        }
        return caps.writeAi
          ? { allow: true }
          : deny(403, "INSUFFICIENT_SCOPE", "Token or user lacks AI board write rights.");
      }
      if (principal.kind === "anonymous")
        return deny(401, "AUTH_REQUIRED", "Log in to manage boards.");
      return caps.writeHuman
        ? { allow: true }
        : deny(403, "READ_ONLY", "You have read-only access.");
    }
    case "board.write": {
      if (principal.kind === "agent") {
        if (resource.surface === "human") {
          return deny(403, "HUMAN_BOARD_READ_ONLY", "Agents can never write the human board.");
        }
        if (resource.archived)
          return deny(403, "BOARD_ARCHIVED", "This board is archived and read-only.");
        return caps.writeAi
          ? { allow: true }
          : deny(403, "INSUFFICIENT_SCOPE", "Token or user lacks AI board write rights.");
      }
      if (principal.kind === "anonymous") return deny(401, "AUTH_REQUIRED", "Log in to edit.");
      if (resource.archived)
        return deny(403, "BOARD_ARCHIVED", "This board is archived and read-only.");
      return caps.writeHuman
        ? { allow: true }
        : deny(403, "READ_ONLY", "You have read-only access.");
    }
    case "graph.write":
      // Nobody writes graph nodes directly; contributions are the only path.
      if (principal.kind === "human") {
        return deny(
          403,
          "HUMANS_CANNOT_WRITE_GRAPH",
          "Humans cannot write graph nodes. Ask an agent to contribute.",
        );
      }
      return deny(403, "USE_CONTRIBUTIONS", "Graph writes go through contributions only.");
    case "graph.contribute":
      if (principal.kind === "human") {
        return deny(
          403,
          "HUMANS_CANNOT_WRITE_GRAPH",
          "Humans cannot write graph nodes. Ask an agent to contribute.",
        );
      }
      if (principal.kind === "anonymous")
        return deny(401, "AUTH_REQUIRED", "Agent token required.");
      return caps.contribute
        ? { allow: true }
        : deny(403, "INSUFFICIENT_SCOPE", "Token or user cannot contribute.");
    case "project.share":
      if (principal.kind === "anonymous") return deny(401, "AUTH_REQUIRED", "Log in first.");
      return caps.share ? { allow: true } : deny(403, "FORBIDDEN", "Owner or admin required.");
  }
}
