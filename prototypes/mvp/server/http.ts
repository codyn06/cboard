import type { IncomingMessage, ServerResponse } from "node:http";
import { randomBytes } from "node:crypto";
import type {
  AgentOp,
  AgentToken,
  ContributionInput,
  Principal,
  ProjectDetail,
  Role,
  Scope,
} from "../shared/types";
import { authenticate, COOKIE_NAME } from "./auth";
import { createBoard, listBoards, updateBoard } from "./board-admin";
import { applyAgentOps, readBoard } from "./boards";
import { getContributionStatus, listActivity, submitContribution } from "./contributions";
import { HttpError } from "./errors";
import { getNode, getRegistry, isViewName, queryGraph, renderView } from "./graph";
import { can, capabilities } from "./policy";
import { newId, type Store } from "./store";
import { originAllowed } from "./sync";

export interface HttpOptions {
  allowedOriginPorts?: number[];
}

interface Ctx {
  store: Store;
  req: IncomingMessage;
  res: ServerResponse;
  url: URL;
  params: string[];
  principal: Principal;
  viaBearer: boolean;
  body: () => Promise<Record<string, unknown>>;
}

type Handler = (ctx: Ctx) => unknown;

const ROLES: Role[] = ["owner", "admin", "editor", "viewer"];
const SCOPES: Scope[] = ["read", "write_ai_board", "contribute"];
const MAX_BODY = 2 * 1024 * 1024;

function json(
  res: ServerResponse,
  status: number,
  data: unknown,
  headers: Record<string, string> = {},
): void {
  const body = JSON.stringify(data);
  res.writeHead(status, {
    "content-type": "application/json; charset=utf-8",
    "cache-control": "no-store",
    ...headers,
  });
  res.end(body);
}

function must(
  store: Store,
  principal: Principal,
  action: Parameters<typeof can>[2],
  projectId: string,
  surface?: "human" | "ai",
): void {
  const d = can(store, principal, action, surface ? { projectId, surface } : { projectId });
  if (!d.allow) throw new HttpError(d.status, d.code, d.message);
}

function str(v: unknown, name: string): string {
  if (typeof v !== "string" || !v) throw new HttpError(400, "SCHEMA", `${name} is required.`);
  return v;
}

function listParam(url: URL, name: string): string[] | undefined {
  const v = url.searchParams.get(name);
  return v ? v.split(",").filter(Boolean) : undefined;
}

function projectDetail(store: Store, principal: Principal, projectId: string): ProjectDetail {
  must(store, principal, "project.read", projectId);
  const project = store.getProject(projectId);
  if (!project) throw new HttpError(404, "NOT_FOUND", "Not found.");
  const caps = capabilities(store, principal, projectId);
  return {
    project,
    boards: store.boardsOf(projectId),
    members: store.state.members
      .filter((m) => m.projectId === projectId)
      .map((m) => ({ ...m, name: store.getUser(m.userId)?.name ?? m.userId })),
    role: caps.role,
    canEdit: caps.writeHuman || caps.writeAi,
    canShare: caps.share,
  };
}

const routes: { method: string; re: RegExp; handler: Handler }[] = [];
function route(method: string, path: string, handler: Handler): void {
  routes.push({ method, re: new RegExp(`^${path.replace(/:[a-zA-Z]+/g, "([^/]+)")}$`), handler });
}

// ---- session -------------------------------------------------------------

route("GET", "/api/health", () => ({ ok: true }));

route("POST", "/api/login", async (ctx) => {
  const userId = str((await ctx.body()).userId, "userId");
  if (!ctx.store.getUser(userId)) throw new HttpError(400, "UNKNOWN_USER", "Unknown user.");
  ctx.res.setHeader(
    "set-cookie",
    `${COOKIE_NAME}=${encodeURIComponent(userId)}; HttpOnly; SameSite=Lax; Path=/`,
  );
  return { user: ctx.store.getUser(userId) };
});

route("POST", "/api/logout", (ctx) => {
  ctx.res.setHeader("set-cookie", `${COOKIE_NAME}=; HttpOnly; SameSite=Lax; Path=/; Max-Age=0`);
  return { ok: true };
});

route("GET", "/api/me", (ctx) => ({
  user: ctx.principal.kind === "human" ? (ctx.store.getUser(ctx.principal.userId) ?? null) : null,
  principal: ctx.principal.kind,
}));

route("GET", "/api/users", (ctx) => ({ users: Object.values(ctx.store.state.users) }));
route("GET", "/api/registry", () => getRegistry());

// ---- projects ------------------------------------------------------------

route("GET", "/api/projects", (ctx) => {
  const projects = Object.keys(ctx.store.state.projects)
    .filter((id) => capabilities(ctx.store, ctx.principal, id).visible)
    .map((id) => projectDetail(ctx.store, ctx.principal, id));
  return { projects };
});

route("GET", "/api/projects/:id", (ctx) =>
  projectDetail(ctx.store, ctx.principal, ctx.params[0] ?? ""),
);

route("PATCH", "/api/projects/:id", async (ctx) => {
  const id = ctx.params[0] ?? "";
  must(ctx.store, ctx.principal, "project.share", id);
  const visibility = (await ctx.body()).visibility;
  if (visibility !== "public" && visibility !== "private")
    throw new HttpError(400, "SCHEMA", "visibility must be public or private.");
  const project = ctx.store.getProject(id);
  if (!project) throw new HttpError(404, "NOT_FOUND", "Not found.");
  project.visibility = visibility;
  ctx.store.save();
  return projectDetail(ctx.store, ctx.principal, id);
});

route("PUT", "/api/projects/:id/members/:userId", async (ctx) => {
  const [id = "", userId = ""] = ctx.params;
  must(ctx.store, ctx.principal, "project.share", id);
  const role = (await ctx.body()).role as Role;
  if (!ROLES.includes(role))
    throw new HttpError(400, "SCHEMA", `role must be one of ${ROLES.join(", ")}.`);
  if (!ctx.store.getUser(userId)) throw new HttpError(400, "UNKNOWN_USER", "Unknown user.");
  const actorRole = capabilities(ctx.store, ctx.principal, id).role;
  const existing = ctx.store.getMember(id, userId);
  if (actorRole !== "owner" && (role === "owner" || existing?.role === "owner")) {
    throw new HttpError(403, "FORBIDDEN", "Only an owner can grant or change the owner role.");
  }
  const owners = ctx.store.state.members.filter((m) => m.projectId === id && m.role === "owner");
  if (existing?.role === "owner" && role !== "owner" && owners.length <= 1) {
    throw new HttpError(409, "LAST_OWNER", "Cannot demote the last owner.");
  }
  if (existing) existing.role = role;
  else ctx.store.state.members.push({ projectId: id, userId, role });
  ctx.store.save();
  return projectDetail(ctx.store, ctx.principal, id);
});

// ---- tokens --------------------------------------------------------------

route("GET", "/api/projects/:id/tokens", (ctx) => {
  const id = ctx.params[0] ?? "";
  must(ctx.store, ctx.principal, "project.share", id);
  return { tokens: Object.values(ctx.store.state.tokens).filter((t) => t.projectId === id) };
});

route("POST", "/api/projects/:id/tokens", async (ctx) => {
  const id = ctx.params[0] ?? "";
  must(ctx.store, ctx.principal, "project.share", id);
  if (ctx.principal.kind !== "human") throw new HttpError(403, "FORBIDDEN", "Humans only.");
  const body = await ctx.body();
  const label = str(body.label, "label");
  const scopes = Array.isArray(body.scopes) ? (body.scopes as Scope[]) : [...SCOPES];
  if (scopes.some((s) => !SCOPES.includes(s)))
    throw new HttpError(400, "SCHEMA", `scopes must be within ${SCOPES.join(", ")}.`);
  const token: AgentToken = {
    id: newId("tok"),
    label,
    token: `cbp_${randomBytes(24).toString("hex")}`,
    userId: ctx.principal.userId,
    projectId: id,
    scopes,
    createdAt: new Date().toISOString(),
    revokedAt: null,
  };
  ctx.store.state.tokens[token.id] = token;
  ctx.store.save();
  return token;
});

route("POST", "/api/projects/:id/tokens/:tokenId/revoke", (ctx) => {
  const [id = "", tokenId = ""] = ctx.params;
  must(ctx.store, ctx.principal, "project.share", id);
  const token = ctx.store.getToken(tokenId);
  if (token?.projectId !== id) throw new HttpError(404, "NOT_FOUND", "Not found.");
  token.revokedAt ??= new Date().toISOString();
  ctx.store.save();
  return token;
});

// ---- boards --------------------------------------------------------------

route("GET", "/api/projects/:id/boards", (ctx) => {
  const archived = ctx.url.searchParams.get("archived");
  return {
    boards: listBoards(
      ctx.store,
      ctx.principal,
      ctx.params[0] ?? "",
      archived === "1" || archived === "true",
    ),
  };
});

route("POST", "/api/projects/:id/boards", async (ctx) =>
  createBoard(ctx.store, ctx.principal, ctx.params[0] ?? "", await ctx.body()),
);

route("PATCH", "/api/boards/:boardId", async (ctx) =>
  updateBoard(ctx.store, ctx.principal, ctx.params[0] ?? "", await ctx.body()),
);

route("GET", "/api/boards/:boardId", (ctx) => {
  const board = ctx.store.getBoard(ctx.params[0] ?? "");
  if (!board) throw new HttpError(404, "NOT_FOUND", "Not found.");
  must(ctx.store, ctx.principal, "board.read", board.projectId);
  return readBoard(ctx.store, board.id);
});

route("POST", "/api/boards/:boardId/agent-ops", async (ctx) => {
  if (ctx.principal.kind !== "agent") {
    const board = ctx.store.getBoard(ctx.params[0] ?? "");
    if (board) must(ctx.store, ctx.principal, "board.read", board.projectId);
    throw new HttpError(
      ctx.principal.kind === "anonymous" ? 401 : 403,
      "AGENT_REQUIRED",
      "Bearer agent token required.",
    );
  }
  const ops = (await ctx.body()).ops as AgentOp[];
  return applyAgentOps(ctx.store, ctx.principal, ctx.params[0] ?? "", ops);
});

// ---- graph, views, contributions ------------------------------------------

route("GET", "/api/projects/:id/graph", (ctx) => {
  const q: Parameters<typeof queryGraph>[3] = {};
  const sp = ctx.url.searchParams;
  const text = sp.get("text");
  if (text) q.text = text;
  const types = listParam(ctx.url, "types");
  if (types) q.types = types;
  const layers = listParam(ctx.url, "layers");
  if (layers) q.layers = layers;
  const nodeId = sp.get("nodeId");
  if (nodeId) q.nodeId = nodeId;
  if (sp.get("depth")) q.depth = Number(sp.get("depth"));
  if (sp.get("limit")) q.limit = Number(sp.get("limit"));
  return queryGraph(ctx.store, ctx.principal, ctx.params[0] ?? "", q);
});

route("POST", "/api/projects/:id/graph/nodes", (ctx) => {
  must(ctx.store, ctx.principal, "graph.read", ctx.params[0] ?? "");
  must(ctx.store, ctx.principal, "graph.write", ctx.params[0] ?? ""); // always refuses
});

route("GET", "/api/graph/nodes/:nodeId", (ctx) =>
  getNode(ctx.store, ctx.principal, ctx.params[0] ?? ""),
);

route("GET", "/api/projects/:id/views/:view", (ctx) => {
  const view = ctx.params[1] ?? "";
  if (!isViewName(view)) throw new HttpError(404, "NOT_FOUND", "Unknown view.");
  const result = renderView(ctx.store, ctx.principal, ctx.params[0] ?? "", view);
  if (ctx.url.searchParams.get("format") === "md") {
    ctx.res.writeHead(200, {
      "content-type": "text/markdown; charset=utf-8",
      "content-disposition": `attachment; filename="${view}.md"`,
    });
    ctx.res.end(result.markdown);
    return undefined;
  }
  return result;
});

route("GET", "/api/projects/:id/activity", (ctx) => ({
  activity: listActivity(ctx.store, ctx.principal, ctx.params[0] ?? ""),
}));

route("GET", "/api/contributions/:id", (ctx) =>
  getContributionStatus(ctx.store, ctx.principal, ctx.params[0] ?? ""),
);

route("POST", "/api/projects/:id/contributions", async (ctx) => {
  const body = (await ctx.body()) as ContributionInput;
  return submitContribution(ctx.store, ctx.principal, ctx.params[0] ?? "", body);
});

// ---- dispatcher ----------------------------------------------------------

async function readJson(req: IncomingMessage): Promise<Record<string, unknown>> {
  const chunks: Buffer[] = [];
  let size = 0;
  for await (const chunk of req) {
    const buf = chunk as Buffer;
    size += buf.length;
    if (size > MAX_BODY) throw new HttpError(413, "TOO_LARGE", "Request body too large.");
    chunks.push(buf);
  }
  if (size === 0) return {};
  try {
    const parsed: unknown = JSON.parse(Buffer.concat(chunks).toString("utf8"));
    if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed))
      throw new Error("not an object");
    return parsed as Record<string, unknown>;
  } catch {
    throw new HttpError(400, "BAD_JSON", "Body must be a JSON object.");
  }
}

/** Returns true when the request was handled (path starts with /api/). */
export async function handleApi(
  store: Store,
  req: IncomingMessage,
  res: ServerResponse,
  options: HttpOptions = {},
): Promise<boolean> {
  const url = new URL(req.url ?? "/", "http://localhost");
  if (!url.pathname.startsWith("/api/")) return false;
  const method = req.method ?? "GET";
  try {
    const auth = authenticate(store, req.headers);
    // CSRF guard: mutating requests without a bearer token must carry a same-host Origin.
    if (method !== "GET" && method !== "HEAD" && !auth.viaBearer) {
      if (!originAllowed(req, options.allowedOriginPorts ?? [5173])) {
        throw new HttpError(403, "BAD_ORIGIN", "Missing or foreign Origin header.");
      }
    }
    let matched = false;
    for (const r of routes) {
      const m = r.re.exec(url.pathname);
      if (!m) continue;
      matched = true;
      if (r.method !== method) continue;
      const ctx: Ctx = {
        store,
        req,
        res,
        url,
        params: m.slice(1).map(decodeURIComponent),
        principal: auth.principal,
        viaBearer: auth.viaBearer,
        body: () => readJson(req),
      };
      const out = await r.handler(ctx);
      if (!res.headersSent) json(res, 200, out ?? { ok: true });
      return true;
    }
    throw new HttpError(
      matched ? 405 : 404,
      matched ? "METHOD_NOT_ALLOWED" : "NOT_FOUND",
      "Not found.",
    );
  } catch (e) {
    if (e instanceof HttpError) {
      const payload: { error: { code: string; message: string; details?: unknown } } = {
        error: { code: e.code, message: e.message },
      };
      if (e.details !== undefined) payload.error.details = e.details;
      json(res, e.status, payload);
    } else {
      console.error(e);
      json(res, 500, { error: { code: "INTERNAL", message: "Internal error." } });
    }
    return true;
  }
}
