import { createHash, randomBytes } from "node:crypto";
import { newId, type Uuid } from "@cboard/contracts";
import type { Db } from "@cboard/postgres";
import { HttpError } from "./http.js";

/** Scopes a personal access token can carry (migration 008 grant check). */
export const TOKEN_SCOPES = [
  "graph:read",
  "graph:contribute",
  "graph:context",
  "board:read",
  "board:write",
] as const;
export type TokenScope = (typeof TOKEN_SCOPES)[number];
const DEFAULT_TOKEN_DAYS = 30;

export interface TokenSummary {
  id: Uuid;
  label: string;
  scopes: TokenScope[];
  created_at: Date;
  expires_at: Date;
  revoked_at: Date | null;
  status: "active" | "expired" | "revoked";
}

/** Maps the SQLSTATEs raised by migration 010 to fixed HTTP errors; rethrows anything else. */
function mapDbError(error: unknown): never {
  const code = (error as { code?: unknown } | null)?.code;
  if (code === "CB451") throw new HttpError(409, "PROJECT_ARCHIVED", "project is archived");
  if (code === "CB403") throw new HttpError(403, "FORBIDDEN", "not allowed for your role");
  if (code === "CB400") throw new HttpError(400, "BAD_REQUEST", "invalid token request");
  if (code === "CB409") throw new HttpError(409, "CONFLICT", "too many active tokens");
  throw error;
}

/**
 * Personal access tokens (#33). The secret has the format `AccessService.authenticate` accepts
 * (`cbp_` + 43 base64url characters); only its SHA-256 hash is stored, so it is shown once.
 */
export class AccessTokens {
  constructor(private readonly db: Db) {}

  /** The caller's role and own tokens in the project, newest first; members only. */
  async list(project: Uuid, actor: Uuid): Promise<{ your_role: string; tokens: TokenSummary[] }> {
    const { rows: role } = await this.db.pool.query<{ role: string | null }>(
      "SELECT cboard_member_role($1, $2) AS role",
      [project, actor],
    );
    const yourRole = role[0]?.role;
    if (!yourRole) throw new HttpError(403, "FORBIDDEN", "not a member of this project");
    const { rows } = await this.db.pool.query<TokenSummary>(
      `SELECT t.id, c.label, g.scopes, t.created_at, t.expires_at,
              COALESCE(t.revoked_at, g.revoked_at) AS revoked_at,
              CASE WHEN t.revoked_at IS NOT NULL OR g.revoked_at IS NOT NULL THEN 'revoked'
                   WHEN t.expires_at <= now() THEN 'expired' ELSE 'active' END AS status
         FROM access_tokens t JOIN agent_grants g ON g.id = t.grant_id
         JOIN agent_clients c ON c.id = g.client_id
        WHERE g.project_id = $1 AND g.user_id = $2
        ORDER BY t.created_at DESC, t.id DESC LIMIT 100`,
      [project, actor],
    );
    return { your_role: yourRole, tokens: rows };
  }

  async issue(
    project: Uuid,
    actor: Uuid,
    input: { label: string; scopes: TokenScope[]; days: number },
  ): Promise<{ token: string } & Omit<TokenSummary, "status" | "revoked_at">> {
    const token = `cbp_${randomBytes(32).toString("base64url")}`;
    const hash = createHash("sha256").update(token).digest("hex");
    const id = newId();
    try {
      await this.db.pool.query(
        "SELECT cboard_issue_token($1, $2, $3, $4, make_interval(days => $5), $6, $7, $8, $9)",
        [actor, project, input.label, input.scopes, input.days, newId(), newId(), id, hash],
      );
    } catch (error) {
      mapDbError(error);
    }
    const { rows } = await this.db.pool.query<Omit<TokenSummary, "status" | "revoked_at">>(
      `SELECT t.id, c.label, g.scopes, t.created_at, t.expires_at
         FROM access_tokens t JOIN agent_grants g ON g.id = t.grant_id
         JOIN agent_clients c ON c.id = g.client_id WHERE t.id = $1`,
      [id],
    );
    const row = rows[0];
    if (!row) throw new HttpError(500, "INTERNAL", "internal error");
    return { token, ...row };
  }

  async revoke(project: Uuid, actor: Uuid, token: Uuid): Promise<boolean> {
    const { rows } = await this.db.pool.query<{ ok: boolean }>(
      "SELECT cboard_revoke_token($1, $2, $3) AS ok",
      [actor, project, token],
    );
    return rows[0]?.ok === true;
  }
}

/** Validates `{label, scopes, days?}` for a new token. */
export function parseTokenRequest(body: unknown): {
  label: string;
  scopes: TokenScope[];
  days: number;
} {
  const record = typeof body === "object" && body !== null ? (body as Record<string, unknown>) : {};
  const label = typeof record["label"] === "string" ? record["label"].trim() : "";
  if (label.length < 1 || label.length > 100) {
    throw new HttpError(400, "BAD_REQUEST", "label must be 1 to 100 characters");
  }
  const scopes = record["scopes"];
  if (
    !Array.isArray(scopes) ||
    scopes.length === 0 ||
    new Set(scopes).size !== scopes.length ||
    !scopes.every((s) => TOKEN_SCOPES.includes(s as TokenScope))
  ) {
    throw new HttpError(
      400,
      "BAD_REQUEST",
      `scopes must be distinct values of ${TOKEN_SCOPES.join(", ")}`,
    );
  }
  const days = record["days"] ?? DEFAULT_TOKEN_DAYS;
  if (typeof days !== "number" || !Number.isInteger(days) || days < 1 || days > 90) {
    throw new HttpError(400, "BAD_REQUEST", "days must be 1..90");
  }
  return { label, scopes: scopes as TokenScope[], days };
}
