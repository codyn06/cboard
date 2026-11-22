import { newId, isUuidV7, type Uuid } from "@cboard/contracts";
import type { Db } from "@cboard/postgres";
import { HttpError } from "./http.js";
import type { SupabaseVerifier } from "./supabase-auth.js";

/** Supabase login wiring for the API. Absent: the auth and members routes answer 404. */
export interface AuthOptions {
  verifier: SupabaseVerifier;
  /** Public values the web app needs to start a Supabase sign-in. */
  publicConfig: { supabaseUrl: string; publishableKey: string; emailSignIn: boolean };
  /** Creates Supabase accounts for invited addresses; absent: invitees must already have one. */
  accountProvisioner?: AccountProvisioner;
}

/**
 * Creates the Supabase account for an invited address (email confirmed, no password), so the
 * person can sign in with GitHub or Google using that address (Supabase links the identity by
 * email). No sign-in link or other credential ever passes through the inviter.
 */
export interface AccountProvisioner {
  ensureAccount(email: string): Promise<"created" | "exists">;
}

export const ROLES = ["admin", "editor", "viewer"] as const;
export type InviteRole = (typeof ROLES)[number];
const DEFAULT_INVITE_DAYS = 7;

/**
 * Maps the SQLSTATEs raised by migration 009 to fixed HTTP errors (database text is never
 * echoed); rethrows anything else.
 */
function mapDbError(error: unknown): never {
  const code = (error as { code?: unknown } | null)?.code;
  if (code === "CB403") throw new HttpError(403, "FORBIDDEN", "not allowed for your role");
  if (code === "CB400") throw new HttpError(400, "BAD_REQUEST", "invalid request");
  if (code === "CB409") throw new HttpError(409, "CONFLICT", "already a member");
  throw error;
}

export type MemberRole = "owner" | InviteRole;

export class Accounts {
  constructor(private readonly db: Db) {}

  /** Invite-only: a user id, or null when the identity has no account and no open invitation. */
  async signIn(subject: string, email: string): Promise<Uuid | null> {
    const { rows } = await this.db.pool.query<{ id: Uuid | null }>(
      "SELECT cboard_sign_in('supabase', $1, $2, $3) AS id",
      [subject, email, newId()],
    );
    return rows[0]?.id ?? null;
  }

  async profile(user: Uuid): Promise<{ email: string; display_name: string | null } | null> {
    const { rows } = await this.db.pool.query<{ email: string; display_name: string | null }>(
      "SELECT email, display_name FROM users WHERE id = $1",
      [user],
    );
    return rows[0] ?? null;
  }

  async role(project: Uuid, user: Uuid): Promise<MemberRole | null> {
    const { rows } = await this.db.pool.query<{ role: MemberRole | null }>(
      "SELECT cboard_member_role($1, $2) AS role",
      [project, user],
    );
    return rows[0]?.role ?? null;
  }

  /** Members and open invitations; owner/admin only (one 403 for non-members and unknown ids). */
  async members(project: Uuid, actor: Uuid) {
    const role = await this.role(project, actor);
    if (role !== "owner" && role !== "admin") {
      throw new HttpError(403, "FORBIDDEN", "only the owner or an admin can manage members");
    }
    const members = await this.db.pool.query<{
      user_id: Uuid;
      role: MemberRole;
      email: string | null;
      display_name: string | null;
    }>(
      `SELECT m.user_id, m.role, u.email, u.display_name FROM project_members m LEFT JOIN users u ON u.id = m.user_id
        WHERE m.project_id = $1 AND m.removed_at IS NULL
        ORDER BY array_position(ARRAY['owner','admin','editor','viewer'], m.role), u.email`,
      [project],
    );
    const invitations = await this.db.pool.query<{
      id: Uuid;
      email: string;
      role: InviteRole;
      created_at: Date;
      expires_at: Date;
    }>(
      `SELECT id, email, role, created_at, expires_at FROM project_invitations
        WHERE project_id = $1 AND accepted_at IS NULL AND revoked_at IS NULL AND expires_at > now()
        ORDER BY created_at DESC`,
      [project],
    );
    return { your_role: role, members: members.rows, invitations: invitations.rows };
  }

  async invite(actor: Uuid, project: Uuid, email: string, role: InviteRole, days: number) {
    const id = newId();
    try {
      await this.db.pool.query(
        "SELECT cboard_invite($1, $2, $3, $4, make_interval(days => $5), $6)",
        [actor, project, email, role, days, id],
      );
    } catch (error) {
      mapDbError(error);
    }
    return this.invitation(project, id);
  }

  async invitation(project: Uuid, id: Uuid) {
    const { rows } = await this.db.pool.query<{
      id: Uuid;
      email: string;
      role: InviteRole;
      expires_at: Date;
    }>(
      `SELECT id, email, role, expires_at FROM project_invitations
        WHERE id = $1 AND project_id = $2 AND accepted_at IS NULL AND revoked_at IS NULL
          AND expires_at > now()`,
      [id, project],
    );
    return rows[0] ?? null;
  }

  async revoke(actor: Uuid, invitation: Uuid): Promise<boolean> {
    try {
      const { rows } = await this.db.pool.query<{ ok: boolean }>(
        "SELECT cboard_revoke_invitation($1, $2) AS ok",
        [actor, invitation],
      );
      return rows[0]?.ok === true;
    } catch (error) {
      mapDbError(error);
    }
  }

  /** Changes an active member's role in place; false when the user is not an active member. */
  async setRole(actor: Uuid, project: Uuid, user: Uuid, role: InviteRole): Promise<boolean> {
    try {
      const { rows } = await this.db.pool.query<{ ok: boolean }>(
        "SELECT cboard_set_member_role($1, $2, $3, $4) AS ok",
        [actor, project, user, role],
      );
      return rows[0]?.ok === true;
    } catch (error) {
      mapDbError(error);
    }
  }

  async remove(actor: Uuid, project: Uuid, user: Uuid): Promise<boolean> {
    try {
      const { rows } = await this.db.pool.query<{ ok: boolean }>(
        "SELECT cboard_remove_member($1, $2, $3) AS ok",
        [actor, project, user],
      );
      return rows[0]?.ok === true;
    } catch (error) {
      mapDbError(error);
    }
  }
}

/** Validates `{email, role, days?}` for a new invitation. */
export function parseInvite(body: unknown): { email: string; role: InviteRole; days: number } {
  const record = typeof body === "object" && body !== null ? (body as Record<string, unknown>) : {};
  const email = typeof record["email"] === "string" ? record["email"].trim().toLowerCase() : "";
  if (!/^[^@\s]+@[^@\s]+$/.test(email) || email.length > 320) {
    throw new HttpError(400, "BAD_REQUEST", "email is invalid");
  }
  const role = record["role"];
  if (!ROLES.includes(role as InviteRole)) {
    throw new HttpError(400, "BAD_REQUEST", "role must be admin, editor or viewer");
  }
  const days = record["days"] ?? DEFAULT_INVITE_DAYS;
  if (typeof days !== "number" || !Number.isInteger(days) || days < 1 || days > 30) {
    throw new HttpError(400, "BAD_REQUEST", "days must be 1..30");
  }
  return { email, role: role as InviteRole, days };
}

/** Validates `{role}` for a role change. */
export function parseRoleChange(body: unknown): InviteRole {
  const role =
    typeof body === "object" && body !== null ? (body as Record<string, unknown>)["role"] : null;
  if (!ROLES.includes(role as InviteRole)) {
    throw new HttpError(400, "BAD_REQUEST", "role must be admin, editor or viewer");
  }
  return role as InviteRole;
}

export function uuidSegment(value: string | undefined, name: string): Uuid {
  if (!isUuidV7(value)) throw new HttpError(400, "BAD_REQUEST", `${name} must be a UUID`);
  return value;
}

/** Supabase Admin API (`POST /auth/v1/admin/users`) with the server-only secret key. */
export function createSupabaseAccountProvisioner(options: {
  projectUrl: string;
  secretKey: string;
  fetchImpl?: typeof fetch;
}): AccountProvisioner {
  const doFetch = options.fetchImpl ?? fetch;
  const endpoint = `${options.projectUrl.replace(/\/+$/, "")}/auth/v1/admin/users`;
  return {
    async ensureAccount(email) {
      const response = await doFetch(endpoint, {
        method: "POST",
        signal: AbortSignal.timeout(10_000),
        headers: {
          apikey: options.secretKey,
          authorization: `Bearer ${options.secretKey}`,
          "content-type": "application/json",
        },
        body: JSON.stringify({ email, email_confirm: true }),
      });
      if (response.ok) return "created";
      const body = (await response.json().catch(() => null)) as Record<string, unknown> | null;
      if (response.status === 422 || body?.["error_code"] === "email_exists") return "exists";
      throw new HttpError(502, "ACCOUNT_SETUP_FAILED", "Supabase did not create the account");
    },
  };
}
