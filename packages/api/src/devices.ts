import {
  createCipheriv,
  createHash,
  createPublicKey,
  diffieHellman,
  generateKeyPairSync,
  hkdfSync,
  randomBytes,
  randomInt,
  type KeyObject,
} from "node:crypto";
import { newId, type Uuid } from "@cboard/contracts";
import type { Db } from "@cboard/postgres";
import { HttpError } from "./http.js";
import { TOKEN_SCOPES, type TokenScope } from "./tokens.js";

/**
 * Browser device-flow login for the CLI (#131, RFC 8628 shapes).
 *
 * Secret handoff scheme "cboard-device-v1" (the CLI decrypts with the same steps):
 *  1. The CLI makes an X25519 key pair and sends the raw 32-byte public key as base64url
 *     (`client_public_key`) to POST /v1/device/code.
 *  2. At approval the server makes an ephemeral X25519 key pair, computes the ECDH shared secret
 *     with the client key and derives key = HKDF-SHA256(ikm = shared, salt = empty,
 *     info = "cboard-device-v1", 32 bytes).
 *  3. It encrypts the token secret (UTF-8) with AES-256-GCM: 12-byte random iv, AAD =
 *     "cboard-device-v1", 16-byte tag.
 *  4. `encrypted_token` = base64url( serverEphemeralPublicKey[32] | iv[12] | ciphertext | tag[16] ).
 * The poll returns it once; the database never holds the plain secret.
 */
export const DEVICE_SCHEME = "cboard-device-v1";
// shortcut: poll and start limits are in-memory counters per API instance (one hosted instance on
// Render), so a second instance would multiply them; move them to a shared store (the database)
// when the API runs on more than one instance.
const USER_CODE_ALPHABET = "ABCDEFGHJKLMNPQRSTUVWXYZ23456789"; // 32 symbols, no I O 0 1
const USER_CODE_LENGTH = 8; // 40 bits
const DEVICE_TTL_SECONDS = 600;
const START_INTERVAL_SECONDS = 5;
export const DEFAULT_DEVICE_DAYS = 30;
const WRITER_ROLES = ["owner", "admin", "editor"];
const WRITE_DEFAULT_SCOPES: TokenScope[] = ["graph:read", "graph:contribute", "graph:context"];

export type DevicePoll =
  | { state: "invalid" | "expired" | "denied" }
  | { state: "pending" | "slow_down"; interval: number }
  | {
      state: "approved";
      encrypted_token: string;
      project_id: Uuid;
      scopes: TokenScope[];
      token_id: Uuid;
      expires_at: string;
    };

export interface DeviceLookup {
  user_code: string;
  status: "pending" | "approved" | "denied" | "consumed" | "expired";
  expires_at: Date;
}

export const formatUserCode = (code: string): string => `${code.slice(0, 4)}-${code.slice(4)}`;

/** `abcd-efgh` -> `ABCDEFGH`; null when it cannot be a user code. */
export function normalizeUserCode(raw: unknown): string | null {
  if (typeof raw !== "string") return null;
  const code = raw.toUpperCase().replace(/[\s-]/g, "");
  return /^[A-HJ-NP-Z2-9]{8}$/.test(code) ? code : null;
}

const hashOf = (value: string) => createHash("sha256").update(value).digest("hex");

function clientKey(publicKey: string): KeyObject {
  const raw = Buffer.from(publicKey, "base64url");
  if (raw.length !== 32 || raw.toString("base64url") !== publicKey) {
    throw new HttpError(400, "BAD_REQUEST", "client_public_key must be a base64url X25519 key");
  }
  return createPublicKey({ key: { kty: "OKP", crv: "X25519", x: publicKey }, format: "jwk" });
}

/** Encrypts `secret` to the client's X25519 public key. See the scheme above. */
export function encryptForClient(publicKey: string, secret: string): string {
  const eph = generateKeyPairSync("x25519");
  let shared: Buffer;
  try {
    shared = diffieHellman({ privateKey: eph.privateKey, publicKey: clientKey(publicKey) });
  } catch {
    throw new HttpError(400, "BAD_REQUEST", "client_public_key is not usable");
  }
  const key = Buffer.from(hkdfSync("sha256", shared, Buffer.alloc(0), DEVICE_SCHEME, 32));
  const iv = randomBytes(12);
  const cipher = createCipheriv("aes-256-gcm", key, iv);
  cipher.setAAD(Buffer.from(DEVICE_SCHEME));
  const body = Buffer.concat([cipher.update(secret, "utf8"), cipher.final()]);
  const ephPublic = Buffer.from(eph.publicKey.export({ format: "jwk" }).x ?? "", "base64url");
  return Buffer.concat([ephPublic, iv, body, cipher.getAuthTag()]).toString("base64url");
}

function mapDbError(error: unknown): never {
  const code = (error as { code?: unknown } | null)?.code;
  if (code === "CB403") throw new HttpError(403, "FORBIDDEN", "not allowed for your role");
  if (code === "CB400") throw new HttpError(400, "BAD_REQUEST", "invalid token request");
  if (code === "CB404") throw new HttpError(404, "NOT_FOUND", "no such request");
  if (code === "CB410") throw new HttpError(410, "GONE", "this request is no longer pending");
  if (code === "CB409") {
    throw new HttpError(
      409,
      "CONFLICT",
      "too many active tokens: revoke a token in Agent tokens and try again",
    );
  }
  throw error;
}

export class Devices {
  constructor(private readonly db: Db) {}

  async start(publicKey: string): Promise<{
    deviceCode: string;
    userCode: string;
    expiresIn: number;
    interval: number;
  }> {
    clientKey(publicKey);
    const deviceCode = randomBytes(32).toString("base64url");
    for (let attempt = 0; attempt < 5; attempt += 1) {
      const userCode = Array.from(
        { length: USER_CODE_LENGTH },
        () => USER_CODE_ALPHABET[randomInt(USER_CODE_ALPHABET.length)],
      ).join("");
      try {
        await this.db.pool.query(
          "SELECT cboard_device_start($1, $2, $3, $4, make_interval(secs => $5), $6)",
          [
            newId(),
            hashOf(deviceCode),
            userCode,
            publicKey,
            DEVICE_TTL_SECONDS,
            START_INTERVAL_SECONDS,
          ],
        );
        return {
          deviceCode,
          userCode,
          expiresIn: DEVICE_TTL_SECONDS,
          interval: START_INTERVAL_SECONDS,
        };
      } catch (error) {
        if ((error as { code?: unknown } | null)?.code !== "23505") throw error; // user code taken
      }
    }
    throw new HttpError(500, "INTERNAL", "internal error");
  }

  async poll(deviceCode: unknown): Promise<DevicePoll> {
    if (typeof deviceCode !== "string" || !/^[A-Za-z0-9_-]{43}$/.test(deviceCode)) {
      return { state: "invalid" };
    }
    const { rows } = await this.db.pool.query<{ r: DevicePoll }>(
      "SELECT cboard_device_poll($1) AS r",
      [hashOf(deviceCode)],
    );
    return rows[0]?.r ?? { state: "invalid" };
  }

  async lookup(userCode: string): Promise<DeviceLookup | null> {
    const { rows } = await this.db.pool.query<DeviceLookup>(
      `SELECT user_code,
              CASE WHEN status = 'pending' AND expires_at <= now() THEN 'expired' ELSE status END
                AS status, expires_at
         FROM device_grants WHERE user_code = $1`,
      [userCode],
    );
    const row = rows[0];
    return row ? { ...row, user_code: formatUserCode(row.user_code) } : null;
  }

  /** The signed-in user's projects with their role, newest membership last. */
  async projects(
    actor: Uuid,
  ): Promise<{ id: Uuid; title: string; role: string; archived: boolean }[]> {
    const { rows } = await this.db.pool.query<{
      id: Uuid;
      title: string;
      role: string;
      archived: boolean;
    }>(
      `SELECT p.id, p.title, m.role, (p.archived_at IS NOT NULL) AS archived FROM project_members m JOIN projects p ON p.id = m.project_id
        WHERE m.user_id = $1 AND m.removed_at IS NULL ORDER BY p.title, p.id LIMIT 200`,
      [actor],
    );
    return rows;
  }

  async approve(
    actor: Uuid,
    userCode: string,
    input: { project: Uuid; days: number; scopes?: TokenScope[]; label: string },
  ): Promise<{ project_id: Uuid; scopes: TokenScope[]; expires_at: Date }> {
    const { rows: grant } = await this.db.pool.query<{ client_public_key: string }>(
      "SELECT client_public_key FROM device_grants WHERE user_code = $1 AND status = 'pending'",
      [userCode],
    );
    if (!grant[0]) throw await this.missingGrant(userCode);
    const { rows: role } = await this.db.pool.query<{ role: string | null }>(
      "SELECT cboard_member_role($1, $2) AS role",
      [input.project, actor],
    );
    if (!role[0]?.role) throw new HttpError(403, "FORBIDDEN", "not a member of this project");
    const scopes =
      input.scopes ??
      (WRITER_ROLES.includes(role[0].role)
        ? WRITE_DEFAULT_SCOPES
        : (["graph:read"] as TokenScope[]));
    const token = `cbp_${randomBytes(32).toString("base64url")}`;
    const encrypted = encryptForClient(grant[0].client_public_key, token);
    try {
      const { rows } = await this.db.pool.query<{ expires_at: Date }>(
        "SELECT cboard_device_approve($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11) AS expires_at",
        [
          actor,
          userCode,
          input.project,
          scopes,
          input.days,
          input.label,
          newId(),
          newId(),
          newId(),
          hashOf(token),
          encrypted,
        ],
      );
      return { project_id: input.project, scopes, expires_at: rows[0]?.expires_at as Date };
    } catch (error) {
      mapDbError(error);
    }
  }

  async deny(actor: Uuid, userCode: string): Promise<void> {
    try {
      const { rows } = await this.db.pool.query<{ ok: boolean }>(
        "SELECT cboard_device_deny($1, $2) AS ok",
        [actor, userCode],
      );
      if (rows[0]?.ok !== true) throw await this.missingGrant(userCode);
    } catch (error) {
      if (error instanceof HttpError) throw error;
      mapDbError(error);
    }
  }

  private async missingGrant(userCode: string): Promise<HttpError> {
    return (await this.lookup(userCode))
      ? new HttpError(410, "GONE", "this request is no longer pending")
      : new HttpError(404, "NOT_FOUND", "no such request");
  }
}

/** Validates the start body `{client_public_key}`. */
export function parseDeviceStart(body: unknown): string {
  const key =
    typeof body === "object" && body !== null
      ? (body as Record<string, unknown>)["client_public_key"]
      : undefined;
  if (typeof key !== "string") {
    throw new HttpError(400, "BAD_REQUEST", "client_public_key is required");
  }
  return key;
}

/** Validates `{user_code, project_id?, days?, scopes?, label?}`; the code is normalized later. */
export function parseDeviceApprove(body: unknown): {
  userCode: unknown;
  project: unknown;
  days: number;
  scopes?: TokenScope[];
  label: string;
} {
  const r = typeof body === "object" && body !== null ? (body as Record<string, unknown>) : {};
  const days = r["days"] ?? DEFAULT_DEVICE_DAYS;
  if (typeof days !== "number" || !Number.isInteger(days) || days < 1 || days > 90) {
    throw new HttpError(400, "BAD_REQUEST", "days must be 1..90");
  }
  const label = typeof r["label"] === "string" ? r["label"].trim() : "CLI login";
  if (label.length < 1 || label.length > 100) {
    throw new HttpError(400, "BAD_REQUEST", "label must be 1 to 100 characters");
  }
  const scopes = r["scopes"];
  if (
    scopes !== undefined &&
    (!Array.isArray(scopes) ||
      scopes.length === 0 ||
      new Set(scopes).size !== scopes.length ||
      !scopes.every((s) => TOKEN_SCOPES.includes(s as TokenScope)))
  ) {
    throw new HttpError(
      400,
      "BAD_REQUEST",
      `scopes must be distinct values of ${TOKEN_SCOPES.join(", ")}`,
    );
  }
  return {
    userCode: r["user_code"],
    project: r["project_id"],
    days,
    ...(scopes === undefined ? {} : { scopes: scopes as TokenScope[] }),
    label,
  };
}
