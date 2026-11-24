import { newId, type Uuid } from "@cboard/contracts";
import type { Db } from "@cboard/postgres";
import { HttpError } from "./http.js";

/** Scopes an OAuth connection can carry: the same five as a personal token (#248). */
export const OAUTH_SCOPES = [
  "graph:read",
  "graph:contribute",
  "graph:context",
  "board:read",
  "board:write",
] as const;
export type OAuthScope = (typeof OAUTH_SCOPES)[number];
const DEFAULT_OAUTH_DAYS = 90;

export interface OAuthGrantSummary {
  id: Uuid;
  client_id: string;
  client_name: string;
  project_id: Uuid;
  project_title: string;
  scopes: OAuthScope[];
  created_at: Date;
  expires_at: Date;
  revoked_at: Date | null;
  status: "active" | "expired" | "revoked";
}

/** Maps the SQLSTATEs raised by migration 023 (and 010 under it) to fixed HTTP errors. */
function mapDbError(error: unknown): never {
  const code = (error as { code?: unknown } | null)?.code;
  if (code === "CB403") throw new HttpError(403, "FORBIDDEN", "not allowed for your role");
  if (code === "CB400") throw new HttpError(400, "BAD_REQUEST", "invalid connection request");
  if (code === "CB409") throw new HttpError(409, "CONFLICT", "too many active tokens");
  throw error;
}

/** OAuth connections of MCP clients (#34): consent stores a grant, revoking it stops the client. */
export class OAuthGrants {
  constructor(private readonly db: Db) {}

  /** The caller's own connections, newest first. */
  async list(actor: Uuid): Promise<OAuthGrantSummary[]> {
    const { rows } = await this.db.pool.query<OAuthGrantSummary>(
      `SELECT o.id, o.client_id, o.client_name, g.project_id, p.title AS project_title, g.scopes,
              o.created_at, t.expires_at, COALESCE(t.revoked_at, g.revoked_at) AS revoked_at,
              CASE WHEN t.revoked_at IS NOT NULL OR g.revoked_at IS NOT NULL THEN 'revoked'
                   WHEN t.expires_at <= now() THEN 'expired' ELSE 'active' END AS status
         FROM oauth_grants o JOIN agent_grants g ON g.id = o.agent_grant_id
         JOIN access_tokens t ON t.grant_id = g.id JOIN projects p ON p.id = g.project_id
        WHERE o.user_id = $1
        ORDER BY o.created_at DESC, o.id DESC LIMIT 100`,
      [actor],
    );
    return rows;
  }

  async create(
    actor: Uuid,
    input: {
      clientId: string;
      clientName: string;
      project: Uuid;
      scopes: OAuthScope[];
      days: number;
    },
  ): Promise<{ id: Uuid; expires_at: Date }> {
    const id = newId();
    let expires: { expires_at: Date } | undefined;
    try {
      const { rows } = await this.db.pool.query<{ expires_at: Date }>(
        "SELECT cboard_oauth_grant_create($1, $2, $3, $4, $5, make_interval(days => $6), $7, $8, $9, $10) AS expires_at",
        [
          actor,
          input.clientId,
          input.clientName,
          input.project,
          input.scopes,
          input.days,
          id,
          newId(),
          newId(),
          newId(),
        ],
      );
      expires = rows[0];
    } catch (error) {
      mapDbError(error);
    }
    if (!expires) throw new HttpError(500, "INTERNAL", "internal error");
    return { id, expires_at: expires.expires_at };
  }

  async revoke(actor: Uuid, grant: Uuid): Promise<boolean> {
    const { rows } = await this.db.pool.query<{ ok: boolean }>(
      "SELECT cboard_oauth_grant_revoke($1, $2) AS ok",
      [actor, grant],
    );
    return rows[0]?.ok === true;
  }
}

/** Validates `{client_id, client_name, project_id, scopes, days?}` for a new connection. */
export function parseOAuthGrantRequest(body: unknown): {
  clientId: string;
  clientName: string;
  project: Uuid;
  scopes: OAuthScope[];
  days: number;
} {
  const record = typeof body === "object" && body !== null ? (body as Record<string, unknown>) : {};
  const clientId = record["client_id"];
  if (typeof clientId !== "string" || !/^[A-Za-z0-9._:-]{1,255}$/.test(clientId)) {
    throw new HttpError(400, "BAD_REQUEST", "client_id is not valid");
  }
  const rawName = record["client_name"];
  const clientName = typeof rawName === "string" ? rawName.trim() : "";
  if (clientName.length < 1 || clientName.length > 200) {
    throw new HttpError(400, "BAD_REQUEST", "client_name must be 1 to 200 characters");
  }
  const project = record["project_id"];
  if (
    typeof project !== "string" ||
    !/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(project)
  ) {
    throw new HttpError(400, "BAD_REQUEST", "project_id must be a UUID");
  }
  const scopes = record["scopes"];
  if (
    !Array.isArray(scopes) ||
    scopes.length === 0 ||
    new Set(scopes).size !== scopes.length ||
    !scopes.every((s) => OAUTH_SCOPES.includes(s as OAuthScope))
  ) {
    throw new HttpError(
      400,
      "BAD_REQUEST",
      `scopes must be distinct values of ${OAUTH_SCOPES.join(", ")}`,
    );
  }
  const days = record["days"] ?? DEFAULT_OAUTH_DAYS;
  if (typeof days !== "number" || !Number.isInteger(days) || days < 1 || days > 90) {
    throw new HttpError(400, "BAD_REQUEST", "days must be 1..90");
  }
  return { clientId, clientName, project: project as Uuid, scopes: scopes as OAuthScope[], days };
}
