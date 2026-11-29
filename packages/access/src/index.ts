import { createHash, randomBytes, randomUUID } from "node:crypto";
import type pg from "pg";
import { evaluateGraphPolicy } from "./policy.js";
export { evaluateGraphPolicy, GRAPH_POLICIES } from "./policy.js";
export type GraphPrincipal =
  | { kind: "anonymous" }
  | { kind: "human"; id: string }
  | {
      kind: "agent";
      id: string;
      userId: string;
      tokenId: string;
      grantId: string;
      scopes: string[];
    };
/**
 * Verifies a Supabase OAuth access token issued to an MCP client (#34): signature, issuer, the
 * exact MCP audience and expiry. Throws on any failure; the message never holds the token.
 */
export interface OAuthTokenVerifier {
  verify(accessToken: string): Promise<{ subject: string; clientId: string }>;
}
export type GraphAction =
  | "graph.read"
  | "graph.contribute"
  | "graph.publish"
  | "board.read"
  | "board.write"
  | "journal.read"
  | "journal.write";
export type ProjectAccess = {
  id: string;
  title: string;
  visibility: "private" | "public";
  owner_id: string;
  readContext: boolean;
  /** Archived projects (#92) stay readable for members and refuse every write. */
  archived: boolean;
};
export type Whoami = {
  project: { id: string; title: string };
  role: string;
  scopes: string[];
  expiresAt: string;
  daysRemaining: number;
  readOnly: boolean;
};
const WRITE_SCOPES = ["graph:contribute", "graph:context", "board:write"];
export class AccessError extends Error {
  constructor(
    public status: number,
    public code: string,
    message?: string,
  ) {
    super(message ?? code);
    this.name = "AccessError";
  }
}
export function hashAccessToken(token: string): string {
  return createHash("sha256").update(token).digest("hex");
}
/** Trusted provisioning API: returns the secret once; persists only its SHA-256 hash.
 * Caller must use an owner connection, an existing grant, and a future expiration.
 */
export async function issueAccessToken(
  client: pg.Pool | pg.PoolClient,
  grantId: string,
  expiresAt: Date,
): Promise<{ token: string; tokenId: string }> {
  if (!Number.isFinite(expiresAt.getTime()) || expiresAt.getTime() <= Date.now())
    throw new AccessError(400, "invalid_expiration");
  const token = `cbp_${randomBytes(32).toString("base64url")}`;
  const tokenId = randomUUID();
  await client.query(
    "INSERT INTO access_tokens(id,grant_id,token_hash,expires_at) VALUES($1,$2,$3,$4)",
    [tokenId, grantId, hashAccessToken(token), expiresAt],
  );
  return { token, tokenId };
}
const uuid = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
type Agent = Extract<GraphPrincipal, { kind: "agent" }>;
const activeToken = `SELECT c.id, g.user_id AS "userId", t.id AS "tokenId", g.id AS "grantId", g.scopes, g.project_id, t.expires_at AS "expiresAt", m.role
 FROM access_tokens t JOIN agent_grants g ON g.id=t.grant_id
 JOIN agent_clients c ON c.id=g.client_id AND c.user_id=g.user_id
 JOIN project_members m ON m.project_id=g.project_id AND m.user_id=g.user_id
 WHERE t.revoked_at IS NULL AND g.revoked_at IS NULL AND t.expires_at > clock_timestamp() AND m.removed_at IS NULL`;
// An OAuth connection (#34) is an agent grant linked from oauth_grants (migration 023). Only the
// newest consent of the (user, client) pair counts, so a revoked newest grant is not bypassed by an
// older one; the user is found through the verified Supabase subject. On a project URL
// (/mcp/p/<id>) the pair is narrowed to that project, so one client can hold one grant per project.
const oauthGrantFor = (byProject: boolean) =>
  activeToken +
  ` AND g.id = (SELECT o.agent_grant_id FROM oauth_grants o
   JOIN auth_identities i ON i.user_id=o.user_id AND i.provider='supabase'${
     byProject ? " JOIN agent_grants og ON og.id=o.agent_grant_id AND og.project_id=$3" : ""
   }
   WHERE i.subject=$1 AND o.client_id=$2 ORDER BY o.created_at DESC, o.id DESC LIMIT 1) LIMIT 1`;
const oauthGrant = oauthGrantFor(false);
const oauthProjectGrant = oauthGrantFor(true);
const jwtShape = /^Bearer ([A-Za-z0-9_-]{1,8192}\.[A-Za-z0-9_-]{1,8192}\.[A-Za-z0-9_-]{1,8192})$/i;
export class AccessService {
  /** `oauth` is set only with CBOARD_MCP_OAUTH=1; without it only personal tokens authenticate. */
  constructor(
    private readonly pool: pg.Pool,
    private readonly oauth?: OAuthTokenVerifier,
  ) {}
  /** With `projectId` (a /mcp/p/<id> URL) the caller must hold a grant for that project. */
  async authenticate(
    authorization: string | undefined,
    projectId?: string,
  ): Promise<GraphPrincipal> {
    if (authorization === undefined) return { kind: "anonymous" };
    const match = /^Bearer (cbp_[A-Za-z0-9_-]{43})$/i.exec(authorization);
    let row: (Agent & { project_id: string }) | undefined;
    if (match?.[1]) {
      row = (
        await this.pool.query<Agent & { project_id: string }>(
          activeToken + " AND t.token_hash=$1",
          [hashAccessToken(match[1])],
        )
      ).rows[0];
      if (row && projectId !== undefined && row.project_id !== projectId.toLowerCase())
        throw new AccessError(
          403,
          "forbidden",
          "This token belongs to another project. Use the URL of its own project.",
        );
    } else {
      const jwt =
        this.oauth && !/^Bearer cbp_/i.test(authorization) ? jwtShape.exec(authorization) : null;
      if (!this.oauth || !jwt?.[1]) throw new AccessError(401, "invalid_token");
      let identity: { subject: string; clientId: string };
      try {
        identity = await this.oauth.verify(jwt[1]);
      } catch {
        throw new AccessError(401, "invalid_token");
      }
      row = (
        await this.pool.query<Agent & { project_id: string }>(
          projectId === undefined ? oauthGrant : oauthProjectGrant,
          projectId === undefined
            ? [identity.subject, identity.clientId]
            : [identity.subject, identity.clientId, projectId],
        )
      ).rows[0];
      // 401, not 403: a client answers invalid_token by signing in again, which is the fix here.
      if (!row && projectId !== undefined)
        throw new AccessError(
          401,
          "invalid_token",
          "This app is not connected to this project. Sign in again and pick it.",
        );
    }
    if (!row) throw new AccessError(401, "invalid_token");
    return {
      kind: "agent",
      id: row.id,
      userId: row.userId,
      tokenId: row.tokenId,
      grantId: row.grantId,
      scopes: row.scopes,
    };
  }
  async authorize(
    principal: GraphPrincipal,
    projectId: string,
    action: GraphAction,
    client?: pg.PoolClient,
    surface?: "human" | "ai",
  ): Promise<ProjectAccess> {
    const db = client ?? this.pool;
    if (!uuid.test(projectId)) throw new AccessError(404, "not_found");
    let scopes: string[] = [];
    let userId = principal.kind === "human" ? principal.id : null;
    if (principal.kind === "agent") {
      if (
        ![principal.id, principal.userId, principal.tokenId, principal.grantId].every((id) =>
          uuid.test(id),
        )
      )
        throw new AccessError(401, "invalid_token");
      const grant = (
        await db.query<Agent & { project_id: string }>(
          activeToken + " AND t.id=$1 AND g.id=$2 AND c.id=$3 AND g.user_id=$4",
          [principal.tokenId, principal.grantId, principal.id, principal.userId],
        )
      ).rows[0];
      if (!grant) throw new AccessError(401, "invalid_token");
      // A token for another project carries no rights here: only the anonymous reader's rights
      // on a public project (no membership, no scopes, so no code context and no writes).
      if (grant.project_id === projectId) {
        scopes = grant.scopes;
        userId = grant.userId;
        // Refresh in place so the contribution layer sees the transaction's current scopes.
        principal.scopes = [...scopes];
      } else userId = null;
    }
    if (userId !== null && !uuid.test(userId)) throw new AccessError(404, "not_found");
    const row = (
      await db.query<
        Omit<ProjectAccess, "readContext" | "archived"> & {
          role: string | null;
          archived_at: Date | null;
        }
      >(
        `SELECT p.*,m.role FROM projects p LEFT JOIN project_members m ON m.project_id=p.id AND m.user_id=$2 AND m.removed_at IS NULL WHERE p.id=$1`,
        [projectId, userId],
      )
    ).rows[0];
    if (!row) throw new AccessError(404, "not_found");
    const member = row.role !== null;
    const allowed = evaluateGraphPolicy({
      kind: principal.kind,
      action,
      public: row.visibility === "public",
      member,
      writer: ["owner", "admin", "editor"].includes(row.role ?? ""),
      scopes,
      ...(surface ? { surface } : {}),
    });
    if (!allowed) {
      const visible = evaluateGraphPolicy({
        kind: principal.kind,
        action: action.startsWith("board.")
          ? "board.read"
          : action.startsWith("journal.")
            ? "journal.read"
            : "graph.read",
        public: row.visibility === "public",
        member,
        writer: false,
        scopes,
      });
      throw new AccessError(visible ? 403 : 404, visible ? "forbidden" : "not_found");
    }
    // After the policy check, so outsiders still see 404 and read-only members 403.
    if (
      row.archived_at instanceof Date &&
      (action === "graph.contribute" ||
        action === "graph.publish" ||
        action === "board.write" ||
        action === "journal.write")
    )
      throw new AccessError(409, "PROJECT_ARCHIVED");
    return {
      id: row.id,
      title: row.title,
      visibility: row.visibility,
      owner_id: row.owner_id,
      archived: row.archived_at instanceof Date,
      readContext:
        member &&
        (principal.kind === "human" ||
          (principal.kind === "agent" && scopes.includes("graph:read"))),
    };
  }
  /** What the calling token is: its project, role, scopes and lifetime. Needs a valid token only. */
  async whoami(principal: GraphPrincipal): Promise<Whoami> {
    if (principal.kind !== "agent" || !uuid.test(principal.tokenId))
      throw new AccessError(401, "invalid_token");
    const row = (
      await this.pool.query<{
        scopes: string[];
        project_id: string;
        expiresAt: Date;
        role: string;
        title: string;
      }>(
        `SELECT a.scopes, a.project_id, a."expiresAt", a.role, p.title FROM (${activeToken} AND t.id=$1) a
         JOIN projects p ON p.id=a.project_id`,
        [principal.tokenId],
      )
    ).rows[0];
    if (!row) throw new AccessError(401, "invalid_token");
    const msLeft = row.expiresAt.getTime() - Date.now();
    return {
      project: { id: row.project_id, title: row.title },
      role: row.role,
      scopes: row.scopes,
      expiresAt: row.expiresAt.toISOString(),
      daysRemaining: Math.max(0, Math.floor(msLeft / 86_400_000)),
      readOnly: !row.scopes.some((s) => WRITE_SCOPES.includes(s)),
    };
  }
  async listProjects(principal: GraphPrincipal): Promise<ProjectAccess[]> {
    // A token lists its own project only; public projects of others are read by id (#193).
    const rows =
      principal.kind === "agent"
        ? await this.pool.query<{ id: string }>(
            "SELECT project_id AS id FROM agent_grants WHERE id=$1",
            [principal.grantId],
          )
        : await this.pool.query<{ id: string }>("SELECT id FROM projects ORDER BY id");
    const projects: ProjectAccess[] = [];
    for (const row of rows.rows) {
      try {
        projects.push(await this.authorize(principal, row.id, "graph.read"));
      } catch (error) {
        if (!(error instanceof AccessError) || error.status !== 404) throw error;
      }
    }
    return projects;
  }
}
