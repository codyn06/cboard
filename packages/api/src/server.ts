import { timingSafeEqual } from "node:crypto";
import { createServer, type IncomingMessage, type Server, type ServerResponse } from "node:http";
import {
  BATCH_MAX_ENTRIES,
  INGEST_TEXT_BODY_MAX_BYTES,
  INGEST_URL_BODY_MAX_BYTES,
  OPS_BODY_MAX_BYTES,
  RAW_CONTENT_MAX_BYTES,
  isUuidV7,
  type BatchEntryResult,
  type Receipt,
  type Uuid,
} from "@cboard/contracts";
import type { OperationService } from "@cboard/operation-service";
import { isProjectArchived, type Db } from "@cboard/postgres";
import {
  Accounts,
  parseInvite,
  parseRoleChange,
  uuidSegment,
  type AuthOptions,
} from "./accounts.js";
import { AccessError, type GraphPrincipal } from "@cboard/access";
import { JournalService } from "./journal.js";
import { NodeVisibilityService } from "./node-visibility.js";
import {
  Projects,
  parseDeleteRequest,
  parseDisplayNameRequest,
  parseProjectRequest,
  parseRenameRequest,
  parseVisibilityRequest,
} from "./projects.js";
import { OAuthGrants, parseOAuthGrantRequest } from "./oauth.js";
import { AccessTokens, parseTokenRequest } from "./tokens.js";
import {
  Devices,
  formatUserCode,
  normalizeUserCode,
  parseDeviceApprove,
  parseDeviceStart,
} from "./devices.js";
import { FailureLockout, RateLimiter, tooMany } from "./rate-limit.js";
import { checkCrossSite, isEncrypted } from "./guard.js";
import { SupabaseTokenError } from "./supabase-auth.js";
import {
  HttpError,
  isJsonContentType,
  parseJson,
  readBody,
  sendError,
  sendJson,
  sendRaw,
} from "./http.js";
import { INGEST_PATH_SEGMENTS, type IngestHandlers, type IngestRoute } from "./ingest-seam.js";
import { memberWorkspaces, relationshipHistory, snapshotStructure } from "./routes-evidence.js";
import { DEFAULT_PAGE, MAX_PAGE, READ_SPECS, Reads, isReadSlug } from "./reads.js";
import {
  CSRF_HEADER,
  SESSION_COOKIE_NAME,
  clearSessionCookie,
  csrfMatches,
  csrfTokenFor,
  humanSessionOf,
  mintSession,
  readCookie,
  serializeSessionCookie,
  sessionKeyFrom,
  verifySession,
  type SessionClaims,
} from "./session.js";

/**
 * The API depends on this narrow type only: there is deliberately no `submit(raw)`
 * reachable from HTTP. Human mutations go through OperationService.submitAsHuman.
 */
export type HumanSubmitter = Pick<OperationService, "submitAsHuman">;

export interface ApiOptions {
  db: Db;
  service: HumanSubmitter;
  /** At least 32 bytes. Development session signing key (see README). */
  sessionSecret: string | Uint8Array;
  /** Exact Origin values accepted on mutating requests. Default: this request's own origin. */
  allowedOrigins?: readonly string[];
  /** Force the Secure cookie attribute (it is also set when the socket is TLS). */
  secureCookies?: boolean;
  sessionTtlSeconds?: number;
  /**
   * Enables POST /v1/dev/session, which mints a session for an existing human member
   * when the caller presents this token. Leave unset to keep minting out of the server.
   */
  devMintToken?: string;
  /** Supabase sign-in, invitations and members. Absent: those routes answer 404. */
  auth?: AuthOptions;
  /** MCP OAuth connections (#34, CBOARD_MCP_OAUTH=1). Absent: the /v1/oauth routes answer 404. */
  oauth?: boolean;
  ingest?: IngestHandlers;
  now?: () => Date;
  /** Origin shown in the device-flow verification URL. Default: the first allowed origin, else the request's. */
  publicOrigin?: string;
  /** Client address for device-flow rate limits. Default: the socket address (no proxy headers are trusted). */
  clientIp?: (req: IncomingMessage) => string;
  /** Device-flow limits (defaults in DEVICE_LIMITS). */
  deviceLimits?: Partial<DeviceLimits>;
}

export interface DeviceLimits {
  /** Requests per minute per IP on the unauthenticated start and poll calls. */
  startPerMinute: number;
  pollPerMinute: number;
  /** Requests per minute per IP, and per user code, on the session calls. */
  sessionPerMinute: number;
  perCodePerMinute: number;
  /** Wrong user codes per signed-in user before a lockout, and its length in seconds. */
  wrongGuesses: number;
  lockoutSeconds: number;
}

/** Floor for the poll interval a client is told to use (RFC 8628 default is 5; 1 is never tight). */
export const MIN_POLL_INTERVAL_SECONDS = 1;

const DEVICE_LIMITS: DeviceLimits = {
  startPerMinute: 20,
  pollPerMinute: 120,
  sessionPerMinute: 60,
  perCodePerMinute: 20,
  wrongGuesses: 5,
  lockoutSeconds: 900,
};

/** A journal entry body is at most 20,000 characters; this leaves room for JSON escaping. */
const JOURNAL_BODY_MAX_BYTES = 256 * 1024;

function jsonObject(raw: unknown): Record<string, unknown> {
  if (typeof raw !== "object" || raw === null || Array.isArray(raw)) {
    throw new HttpError(400, "BAD_REQUEST", "body must be a JSON object");
  }
  return raw as Record<string, unknown>;
}

/** AccessError codes are stable lower-case or upper-case tokens; map them to the API's error shape. */
function journalError(error: AccessError): HttpError {
  switch (error.status) {
    case 400:
      return new HttpError(400, "BAD_REQUEST", error.code);
    case 401:
      return new HttpError(401, "UNAUTHENTICATED", "a valid session is required");
    case 403:
      return new HttpError(403, "FORBIDDEN", "not allowed");
    case 409:
      return new HttpError(409, error.code, "project is archived");
    default:
      return new HttpError(404, "NOT_FOUND", "not found");
  }
}

/** A delete confirmation carries one project title (at most 200 characters). */
const DELETE_CONFIRM_BODY_MAX_BYTES = 4096;

const INGEST_LIMITS: Record<IngestRoute, number> = {
  url: INGEST_URL_BODY_MAX_BYTES,
  doi: INGEST_URL_BODY_MAX_BYTES,
  paste: INGEST_TEXT_BODY_MAX_BYTES,
  upload: RAW_CONTENT_MAX_BYTES,
};

/** HTTP status for a receipt. The body always carries the receipt unchanged. */
export function receiptStatus(receipt: Receipt): number {
  switch (receipt.outcome) {
    case "ACCEPTED":
      return 200;
    case "CONFLICTED":
      return receipt.reason_code === "SERIALIZATION_RETRY_EXHAUSTED" ? 503 : 409;
    case "REJECTED":
      switch (receipt.reason_code) {
        case "UNAUTHENTICATED":
          return 401;
        case "AUTHORIZATION_DENIED":
        case "NOT_VISIBLE":
          return 403;
        case "IDEMPOTENCY_KEY_REUSED":
          return 409;
        default:
          return 422;
      }
  }
}

const unauthenticated = () => new HttpError(401, "UNAUTHENTICATED", "a valid session is required");
const forbidden = () => new HttpError(403, "FORBIDDEN", "not a member of this workspace");
const notFound = () => new HttpError(404, "NOT_FOUND", "no such route");
const unsupportedType = () =>
  new HttpError(415, "UNSUPPORTED_MEDIA_TYPE", "content-type must be application/json");

function constantTimeEquals(a: string, b: string): boolean {
  const left = Buffer.from(a);
  const right = Buffer.from(b);
  return left.length === right.length && timingSafeEqual(left, right);
}

/** Only the x-cboard-* metadata headers reach a handler: never the cookie or CSRF token. */
function ingestHeaders(req: IncomingMessage): Record<string, string | undefined> {
  const out: Record<string, string | undefined> = {};
  for (const [name, value] of Object.entries(req.headers)) {
    if (name.startsWith("x-cboard-") && name !== CSRF_HEADER) {
      out[name] = Array.isArray(value) ? value.join(",") : value;
    }
  }
  return out;
}

function envelopeWorkspace(raw: unknown): Uuid | null {
  if (typeof raw !== "object" || raw === null) return null;
  const id = (raw as Record<string, unknown>)["workspace_id"];
  return isUuidV7(id) ? id : null;
}

function envelopeOperationId(raw: unknown): Uuid | null {
  if (typeof raw !== "object" || raw === null) return null;
  const id = (raw as Record<string, unknown>)["operation_id"];
  return isUuidV7(id) ? id : null;
}

function uuidParam(value: string | null, name: string): Uuid | null {
  if (value === null) return null;
  if (!isUuidV7(value)) throw new HttpError(400, "BAD_REQUEST", `${name} must be a UUID`);
  return value;
}

function pageParams(url: URL, allowed: readonly string[]) {
  for (const name of url.searchParams.keys()) {
    if (name !== "limit" && name !== "after" && !allowed.includes(name)) {
      throw new HttpError(400, "BAD_REQUEST", `unknown query parameter ${name}`);
    }
  }
  const rawLimit = url.searchParams.get("limit");
  const limit = rawLimit === null ? DEFAULT_PAGE : Number(rawLimit);
  if (!Number.isInteger(limit) || limit < 1 || limit > MAX_PAGE) {
    throw new HttpError(400, "BAD_REQUEST", `limit must be 1..${String(MAX_PAGE)}`);
  }
  return { limit, rawAfter: url.searchParams.get("after") };
}

export function createApiServer(options: ApiOptions): Server {
  const key = sessionKeyFrom(options.sessionSecret);
  const now = options.now ?? (() => new Date());
  const allowedOrigins = options.allowedOrigins ?? [];
  const reads = new Reads(options.db);
  const accounts = new Accounts(options.db);
  const tokens = new AccessTokens(options.db);
  const oauthGrants = new OAuthGrants(options.db);
  const projects = new Projects(options.db);
  const journal = new JournalService(options.db.pool);
  const nodeVisibility = new NodeVisibilityService(options.db.pool);
  const devices = new Devices(options.db);
  const limits = { ...DEVICE_LIMITS, ...options.deviceLimits };
  const limiter = new RateLimiter(now);
  const lockout = new FailureLockout(
    now,
    limits.wrongGuesses,
    900_000,
    limits.lockoutSeconds * 1000,
  );

  const clientIp =
    options.clientIp ?? ((req: IncomingMessage) => req.socket.remoteAddress ?? "unknown");

  function limit(key: string, max: number): void {
    const wait = limiter.take(key, max, 60_000);
    if (wait > 0) throw tooMany(wait);
  }

  function verificationUrl(req: IncomingMessage): string {
    const host = req.headers.host ?? "localhost";
    const origin =
      options.publicOrigin ??
      allowedOrigins[0] ??
      `${isEncrypted(req) ? "https" : "http"}://${host}`;
    return `${origin.replace(/\/$/, "")}/device`;
  }

  /** Unauthenticated: the CLI starts a device grant. */
  async function deviceStart(req: IncomingMessage, res: ServerResponse) {
    limit(`device-start:${clientIp(req)}`, limits.startPerMinute);
    if (!isJsonContentType(req)) throw unsupportedType();
    const publicKey = parseDeviceStart(parseJson(await readBody(req, INGEST_URL_BODY_MAX_BYTES)));
    const grant = await devices.start(publicKey);
    const url = verificationUrl(req);
    const userCode = formatUserCode(grant.userCode);
    sendJson(res, 200, {
      device_code: grant.deviceCode,
      user_code: userCode,
      verification_uri: url,
      verification_uri_complete: `${url}?code=${userCode}`,
      expires_in: grant.expiresIn,
      interval: grant.interval,
    });
  }

  /** Never tell a client to poll faster than the floor, whatever the stored interval says (#157). */
  const pollInterval = (r: { interval: number }) => Math.max(MIN_POLL_INTERVAL_SECONDS, r.interval);

  /** Unauthenticated: the CLI polls with its device code (RFC 8628 errors, flat body). */
  async function deviceToken(req: IncomingMessage, res: ServerResponse) {
    limit(`device-poll:${clientIp(req)}`, limits.pollPerMinute);
    if (!isJsonContentType(req)) throw unsupportedType();
    const body = parseJson(await readBody(req, INGEST_URL_BODY_MAX_BYTES));
    const code =
      typeof body === "object" && body !== null
        ? (body as Record<string, unknown>)["device_code"]
        : undefined;
    const result = await devices.poll(code);
    switch (result.state) {
      case "approved":
        sendJson(res, 200, {
          encrypted_token: result.encrypted_token,
          project_id: result.project_id,
          scopes: result.scopes,
          token_id: result.token_id,
          expires_at: result.expires_at,
        });
        return;
      case "pending":
        sendJson(res, 400, { error: "authorization_pending", interval: pollInterval(result) });
        return;
      case "slow_down":
        sendJson(
          res,
          400,
          { error: "slow_down", interval: pollInterval(result) },
          { "retry-after": String(pollInterval(result)) },
        );
        return;
      case "expired":
        sendJson(res, 400, { error: "expired_token" });
        return;
      case "denied":
        sendJson(res, 400, { error: "access_denied" });
        return;
      case "invalid":
        sendJson(res, 400, { error: "invalid_grant" });
        return;
    }
  }

  /** Session calls that name a user code: per-IP and per-code limits, wrong-guess lockout. */
  function guessGuard(req: IncomingMessage, claims: SessionClaims, raw: unknown): string {
    const wait = lockout.locked(claims.principal_id);
    if (wait > 0) throw tooMany(wait);
    limit(`device-session:${clientIp(req)}`, limits.sessionPerMinute);
    const code = normalizeUserCode(raw);
    if (code === null) {
      lockout.fail(claims.principal_id);
      throw new HttpError(404, "NOT_FOUND", "no such request");
    }
    limit(`device-code:${code}`, limits.perCodePerMinute);
    return code;
  }

  /** `s` is the path after /v1/device; the caller has a session (and CSRF when mutating). */
  async function deviceSession(
    s: string[],
    req: IncomingMessage,
    res: ServerResponse,
    claims: SessionClaims,
    mutating: boolean,
  ) {
    const actor = claims.principal_id;
    const name = s[0];
    if (s.length !== 1) throw notFound();
    if (name === "projects" && !mutating) {
      sendJson(res, 200, { projects: await devices.projects(actor) });
      return;
    }
    if (name === "projects" && mutating) {
      if (!isJsonContentType(req)) throw unsupportedType();
      const input = parseProjectRequest(parseJson(await readBody(req, INGEST_URL_BODY_MAX_BYTES)));
      sendJson(res, 201, await projects.create(actor, input));
      return;
    }
    if (!mutating || (name !== "lookup" && name !== "approve" && name !== "deny")) throw notFound();
    if (!isJsonContentType(req)) throw unsupportedType();
    const raw = parseJson(await readBody(req, INGEST_URL_BODY_MAX_BYTES));
    const body = typeof raw === "object" && raw !== null ? (raw as Record<string, unknown>) : {};
    const code = guessGuard(req, claims, body["user_code"]);
    const countMiss = (error: unknown): never => {
      if (error instanceof HttpError && error.status === 404) lockout.fail(actor);
      throw error;
    };
    if (name === "lookup") {
      const found = await devices.lookup(code);
      if (!found) countMiss(new HttpError(404, "NOT_FOUND", "no such request"));
      sendJson(res, 200, found);
      return;
    }
    if (name === "deny") {
      await devices.deny(actor, code).catch(countMiss);
      sendJson(res, 200, { ok: true });
      return;
    }
    const input = parseDeviceApprove(body);
    const project = typeof input.project === "string" ? input.project : "";
    if (!isUuidV7(project)) throw new HttpError(400, "BAD_REQUEST", "project_id must be a UUID");
    const approved = await devices
      .approve(actor, code, {
        project,
        days: input.days,
        label: input.label,
        ...(input.scopes === undefined ? {} : { scopes: input.scopes }),
      })
      .catch(countMiss);
    sendJson(res, 200, approved);
  }

  const secureFor = (req: IncomingMessage): boolean =>
    options.secureCookies === true || isEncrypted(req);

  /** Verified cookie -> claims. The only source of identity in this server. */
  function authenticate(req: IncomingMessage): SessionClaims {
    const cookie = readCookie(req.headers.cookie, SESSION_COOKIE_NAME);
    const claims = cookie === null ? null : verifySession(key, cookie, now());
    if (!claims) throw unauthenticated();
    return claims;
  }

  function requireCsrf(req: IncomingMessage, claims: SessionClaims): void {
    const presented = req.headers[CSRF_HEADER];
    if (
      !csrfMatches(key, claims.session_id, typeof presented === "string" ? presented : undefined)
    ) {
      throw new HttpError(403, "CSRF_REJECTED", `missing or invalid ${CSRF_HEADER} header`);
    }
  }

  /** Membership is read from the database on every request, never cached in the cookie. */
  async function requireMember(workspace: string, claims: SessionClaims): Promise<Uuid> {
    // One response for unknown workspaces and non-members: no existence oracle.
    if (
      !isUuidV7(workspace) ||
      !(await options.db.tx("READ COMMITTED", (tx) =>
        tx.isMember(workspace, claims.principal_id, "human"),
      ))
    ) {
      throw forbidden();
    }
    return workspace;
  }

  async function postOperation(req: IncomingMessage, res: ServerResponse, claims: SessionClaims) {
    if (!isJsonContentType(req)) throw unsupportedType();
    const raw = parseJson(await readBody(req, OPS_BODY_MAX_BYTES));
    const workspace = envelopeWorkspace(raw);
    // An unparseable workspace_id is left for submitAsHuman to reject as ENVELOPE_INVALID.
    if (workspace !== null) await requireMember(workspace, claims);
    const receipt = await options.service.submitAsHuman(raw, humanSessionOf(claims));
    sendJson(res, receiptStatus(receipt), { receipt });
  }

  async function postBatch(req: IncomingMessage, res: ServerResponse, claims: SessionClaims) {
    if (!isJsonContentType(req)) throw unsupportedType();
    const body = parseJson(await readBody(req, OPS_BODY_MAX_BYTES));
    const operations =
      typeof body === "object" && body !== null
        ? (body as { operations?: unknown }).operations
        : undefined;
    if (!Array.isArray(operations) || operations.length === 0) {
      throw new HttpError(400, "BAD_BATCH", "operations must be a non-empty array");
    }
    if (operations.length > BATCH_MAX_ENTRIES) {
      throw new HttpError(
        422,
        "BATCH_LIMIT_EXCEEDED",
        `a batch holds at most ${String(BATCH_MAX_ENTRIES)} operations`,
      );
    }
    // Membership for every workspace is checked before anything executes.
    const workspaces = new Set<Uuid>();
    for (const entry of operations as unknown[]) {
      const workspace = envelopeWorkspace(entry);
      if (workspace !== null) workspaces.add(workspace);
    }
    for (const workspace of workspaces) await requireMember(workspace, claims);

    // Entries run in order and stop at the first non-ACCEPTED outcome, because later
    // entries may depend on earlier ones. Skipped entries are reported, never faked.
    const session = humanSessionOf(claims);
    const results: BatchEntryResult[] = [];
    let blockedBy: Uuid | null = null;
    for (const entry of operations as unknown[]) {
      if (blockedBy !== null) {
        results.push({ status: "not_attempted", blocked_by: blockedBy });
        continue;
      }
      try {
        const receipt = await options.service.submitAsHuman(entry, session);
        results.push({ status: "receipt", receipt });
        if (receipt.outcome !== "ACCEPTED") blockedBy = receipt.operation_id;
      } catch {
        // Outcome unknown: the entry may be retried with its same idempotency key.
        results.push({ status: "transport_error", retryable: true });
        blockedBy = envelopeOperationId(entry) ?? claims.principal_id;
      }
    }
    sendJson(res, 200, { results });
  }

  async function postDevSession(req: IncomingMessage, res: ServerResponse) {
    if (options.devMintToken === undefined) throw notFound();
    const token = req.headers["x-cboard-dev-mint-token"];
    if (typeof token !== "string" || !constantTimeEquals(token, options.devMintToken)) {
      throw unauthenticated();
    }
    if (!isJsonContentType(req)) throw unsupportedType();
    const body = parseJson(await readBody(req, INGEST_URL_BODY_MAX_BYTES));
    const record =
      typeof body === "object" && body !== null ? (body as Record<string, unknown>) : {};
    const principal = record["principal_id"];
    if (!isUuidV7(principal))
      throw new HttpError(400, "BAD_REQUEST", "principal_id must be a UUID");
    const member = await options.db.pool.query(
      `SELECT 1 FROM workspace_members
       WHERE principal_id = $1 AND kind = 'human' AND removed_at IS NULL LIMIT 1`,
      [principal],
    );
    if (member.rowCount === 0) throw forbidden();
    const requested = record["ttl_seconds"];
    const ttl = typeof requested === "number" ? requested : options.sessionTtlSeconds;
    let minted;
    try {
      minted = mintSession(key, principal, {
        now: now(),
        ...(ttl === undefined ? {} : { ttlSeconds: ttl }),
      });
    } catch {
      throw new HttpError(400, "BAD_REQUEST", "ttl_seconds is out of range");
    }
    sendJson(
      res,
      201,
      {
        principal_id: minted.claims.principal_id,
        session_id: minted.claims.session_id,
        expires_at: minted.claims.expires_at,
        csrf_token: minted.csrfToken,
      },
      { "set-cookie": serializeSessionCookie(minted, { secure: secureFor(req), now: now() }) },
    );
  }

  function sessionResponse(
    res: ServerResponse,
    req: IncomingMessage,
    minted: ReturnType<typeof mintSession>,
    extra: Record<string, unknown> = {},
  ) {
    sendJson(
      res,
      201,
      {
        principal_id: minted.claims.principal_id,
        session_id: minted.claims.session_id,
        expires_at: minted.claims.expires_at,
        csrf_token: minted.csrfToken,
        ...extra,
      },
      { "set-cookie": serializeSessionCookie(minted, { secure: secureFor(req), now: now() }) },
    );
  }

  /** Exchanges a verified Supabase access token for the cboard session cookie (invite-only). */
  async function postAuthSession(req: IncomingMessage, res: ServerResponse) {
    const auth = options.auth;
    if (!auth) throw notFound();
    if (!isJsonContentType(req)) throw unsupportedType();
    const body = parseJson(await readBody(req, INGEST_URL_BODY_MAX_BYTES));
    const token =
      typeof body === "object" && body !== null
        ? (body as Record<string, unknown>)["access_token"]
        : undefined;
    if (typeof token !== "string") {
      throw new HttpError(400, "BAD_REQUEST", "access_token is required");
    }
    let identity;
    try {
      identity = await auth.verifier.verify(token);
    } catch (error) {
      if (error instanceof SupabaseTokenError) {
        throw new HttpError(401, "INVALID_TOKEN", "the sign-in token was not accepted");
      }
      throw error;
    }
    const user = await accounts.signIn(identity.subject, identity.email);
    if (user === null) {
      throw new HttpError(403, "NOT_INVITED", "this account has not been invited to cboard");
    }
    const minted = mintSession(key, user, {
      now: now(),
      ...(options.sessionTtlSeconds === undefined ? {} : { ttlSeconds: options.sessionTtlSeconds }),
    });
    sessionResponse(res, req, minted, { email: identity.email });
  }

  /** `s` is the path after /v1/projects/:projectId; the caller is authenticated (and CSRF-checked). */
  async function projectMembers(
    project: Uuid,
    s: string[],
    req: IncomingMessage,
    res: ServerResponse,
    claims: SessionClaims,
    mutating: boolean,
  ) {
    const auth = options.auth;
    if (!auth) throw notFound();
    const actor = claims.principal_id;
    if (!mutating && s[0] === "members" && s.length === 1) {
      sendJson(res, 200, await accounts.members(project, actor));
      return;
    }
    if (mutating && s[0] === "invitations" && s.length === 1) {
      if (!isJsonContentType(req)) throw unsupportedType();
      const input = parseInvite(parseJson(await readBody(req, INGEST_URL_BODY_MAX_BYTES)));
      const invitation = await accounts.invite(actor, project, input.email, input.role, input.days);
      if (!invitation) throw new HttpError(500, "INTERNAL", "internal error");
      // The invitee signs in with GitHub or Google as that address; the invitation is accepted
      // then. No sign-in link is created (it would be a credential held by the inviter).
      const account = auth.accountProvisioner
        ? await auth.accountProvisioner.ensureAccount(invitation.email)
        : "unmanaged";
      sendJson(res, 201, { invitation, account });
      return;
    }
    if (mutating && s[0] === "invitations" && s[2] === "revoke" && s.length === 3) {
      if (!(await accounts.revoke(actor, uuidSegment(s[1], "invitation id")))) {
        throw new HttpError(404, "NOT_FOUND", "no open invitation");
      }
      sendJson(res, 200, { ok: true });
      return;
    }
    if (mutating && s[0] === "members" && s[2] === "role" && s.length === 3) {
      const user = uuidSegment(s[1], "user id");
      if (!isJsonContentType(req)) throw unsupportedType();
      const role = parseRoleChange(parseJson(await readBody(req, INGEST_URL_BODY_MAX_BYTES)));
      if (!(await accounts.setRole(actor, project, user, role))) {
        throw new HttpError(404, "NOT_FOUND", "not a member");
      }
      sendJson(res, 200, { ok: true, role });
      return;
    }
    if (mutating && s[0] === "members" && s[2] === "remove" && s.length === 3) {
      const user = uuidSegment(s[1], "user id");
      if (!(await accounts.remove(actor, project, user))) {
        throw new HttpError(404, "NOT_FOUND", "not a member");
      }
      sendJson(res, 200, { ok: true });
      return;
    }
    throw notFound();
  }

  /**
   * OAuth connections of MCP clients (#34). `s` is the path after /v1/oauth; the caller is a session
   * principal (CSRF-checked when mutating), so a bearer token can never grant itself access.
   */
  async function oauthSession(
    s: string[],
    req: IncomingMessage,
    res: ServerResponse,
    claims: SessionClaims,
    mutating: boolean,
  ) {
    if (!options.oauth || s[0] !== "grants") throw notFound();
    const actor = claims.principal_id;
    if (!mutating && s.length === 1) {
      sendJson(
        res,
        200,
        { grants: await oauthGrants.list(actor) },
        { "cache-control": "no-store" },
      );
      return;
    }
    if (mutating && s.length === 1) {
      if (!isJsonContentType(req)) throw unsupportedType();
      const input = parseOAuthGrantRequest(
        parseJson(await readBody(req, INGEST_URL_BODY_MAX_BYTES)),
      );
      sendJson(res, 201, await oauthGrants.create(actor, input), { "cache-control": "no-store" });
      return;
    }
    if (mutating && s[2] === "revoke" && s.length === 3) {
      if (!(await oauthGrants.revoke(actor, uuidSegment(s[1], "grant id")))) {
        throw new HttpError(404, "NOT_FOUND", "no active connection");
      }
      sendJson(res, 200, { ok: true });
      return;
    }
    throw notFound();
  }

  /**
   * Personal access tokens (#33). `s` is the path after /v1/projects/:projectId/tokens; the caller
   * is a session principal (and CSRF-checked when mutating). Bearer tokens never reach here, so a
   * token cannot issue more tokens.
   */
  async function projectTokens(
    project: Uuid,
    s: string[],
    req: IncomingMessage,
    res: ServerResponse,
    claims: SessionClaims,
    mutating: boolean,
  ) {
    const actor = claims.principal_id;
    if (!mutating && s.length === 0) {
      sendJson(res, 200, await tokens.list(project, actor));
      return;
    }
    if (mutating && s.length === 0) {
      if (!isJsonContentType(req)) throw unsupportedType();
      const input = parseTokenRequest(parseJson(await readBody(req, INGEST_URL_BODY_MAX_BYTES)));
      sendJson(res, 201, await tokens.issue(project, actor, input), {
        "cache-control": "no-store",
      });
      return;
    }
    if (mutating && s[1] === "revoke" && s.length === 2) {
      if (!(await tokens.revoke(project, actor, uuidSegment(s[0], "token id")))) {
        throw new HttpError(404, "NOT_FOUND", "no active token");
      }
      sendJson(res, 200, { ok: true });
      return;
    }
    throw notFound();
  }

  /**
   * Project journals. `s` is the path after /v1/projects/:projectId/journal. Session principals
   * only (people write the human journal); the service decides access, outsiders get 404.
   */
  async function projectJournal(
    project: Uuid,
    s: string[],
    method: string,
    url: URL,
    req: IncomingMessage,
    res: ServerResponse,
    claims: SessionClaims,
  ) {
    const principal: GraphPrincipal = { kind: "human", id: claims.principal_id };
    const body = async (): Promise<Record<string, unknown>> => {
      if (!isJsonContentType(req)) throw unsupportedType();
      return jsonObject(parseJson(await readBody(req, JOURNAL_BODY_MAX_BYTES)));
    };
    try {
      if (method === "GET" && s.length === 0) {
        const q = url.searchParams;
        for (const name of q.keys()) {
          if (!["journal", "kind", "since", "limit", "cursor"].includes(name)) {
            throw new HttpError(400, "BAD_REQUEST", `unknown query parameter ${name}`);
          }
        }
        const rawLimit = q.get("limit");
        sendJson(
          res,
          200,
          await journal.list(principal, project, {
            ...(q.has("journal") ? { journal: q.get("journal") } : {}),
            ...(q.has("kind") ? { kind: q.get("kind") } : {}),
            ...(q.has("since") ? { since: q.get("since") } : {}),
            ...(q.has("cursor") ? { cursor: q.get("cursor") } : {}),
            ...(rawLimit === null ? {} : { limit: Number(rawLimit) }),
          }),
          { "cache-control": "no-store" },
        );
        return;
      }
      if (method === "POST" && s.length === 0) {
        sendJson(res, 201, await journal.create(principal, project, await body()));
        return;
      }
      const entry = s[0];
      if (entry !== undefined && method === "PATCH" && s.length === 1) {
        const { title, body_md, tags } = await body();
        sendJson(
          res,
          200,
          await journal.update(principal, project, entry, { title, body_md, tags }),
        );
        return;
      }
      if (entry !== undefined && method === "DELETE" && s.length === 1) {
        await journal.remove(principal, project, entry);
        sendJson(res, 200, { ok: true });
        return;
      }
      if (entry !== undefined && method === "POST" && s[1] === "done" && s.length === 2) {
        // An empty body toggles; {"done": true|false} sets.
        const raw = await readBody(req, JOURNAL_BODY_MAX_BYTES);
        if (raw.length > 0 && !isJsonContentType(req)) throw unsupportedType();
        const done = raw.length === 0 ? undefined : jsonObject(parseJson(raw))["done"];
        sendJson(res, 200, await journal.setDone(principal, project, entry, done));
        return;
      }
    } catch (error) {
      if (error instanceof AccessError) throw journalError(error);
      throw error;
    }
    throw notFound();
  }

  /** `s` is the path after /v1/workspaces/:workspaceId. */
  async function getWorkspaceRead(
    workspace: Uuid,
    s: string[],
    url: URL,
    res: ServerResponse,
  ): Promise<void> {
    const [resource = "", id, sub] = s;
    if (resource === "boards" && id !== undefined && sub === "contents" && s.length === 3) {
      pageParams(url, []);
      const contents = await reads.boardContents(workspace, uuidParam(id, "board id") as Uuid);
      if (!contents) throw new HttpError(404, "NOT_FOUND", "board not found");
      sendJson(res, 200, contents);
      return;
    }
    if (
      resource === "strokes" &&
      id !== undefined &&
      (sub === "chunks" || sub === "chunk-list") &&
      s.length === 3
    ) {
      const { limit, rawAfter } = pageParams(url, []);
      const afterIdx = rawAfter === null ? -1 : Number(rawAfter);
      if (!Number.isInteger(afterIdx) || afterIdx < -1) {
        throw new HttpError(400, "BAD_REQUEST", "after must be a chunk index");
      }
      const json = await reads.strokeChunksJson(workspace, uuidParam(id, "stroke id") as Uuid, {
        afterIdx,
        limit,
        bodies: sub === "chunks",
      });
      if (json === null) throw new HttpError(404, "NOT_FOUND", "stroke not found");
      sendRaw(res, 200, json);
      return;
    }
    if (resource === "snapshots" && id !== undefined && sub === "structure" && s.length === 3) {
      pageParams(url, []);
      const view = await snapshotStructure(options.db, workspace, uuidParam(id, "id") as Uuid);
      if (!view) throw new HttpError(404, "NOT_FOUND", "snapshot not found");
      sendJson(res, 200, view);
      return;
    }
    if (resource === "relationships" && id !== undefined && sub === "history" && s.length === 3) {
      pageParams(url, []);
      const revisions = await relationshipHistory(
        options.db,
        workspace,
        uuidParam(id, "id") as Uuid,
      );
      if (!revisions) throw new HttpError(404, "NOT_FOUND", "relationship not found");
      sendJson(res, 200, { revisions });
      return;
    }
    if (!isReadSlug(resource) || s.length > 2) throw notFound();
    if (id !== undefined) {
      pageParams(url, []);
      const record = await reads.get(workspace, resource, uuidParam(id, "id") as Uuid);
      if (!record) throw new HttpError(404, "NOT_FOUND", `${resource} record not found`);
      sendJson(res, 200, { record });
      return;
    }
    const filterNames: readonly string[] = READ_SPECS[resource].filters;
    const { limit, rawAfter } = pageParams(url, filterNames);
    const filters: Partial<Record<string, Uuid>> = {};
    for (const name of filterNames) {
      const value = uuidParam(url.searchParams.get(name), name);
      if (value !== null) filters[name] = value;
    }
    const page = await reads.list(workspace, resource, {
      filters,
      after: uuidParam(rawAfter, "after"),
      limit,
    });
    sendJson(res, 200, { records: page.records, next_after: page.next });
  }

  async function postIngest(
    workspace: Uuid,
    s: string[],
    req: IncomingMessage,
    res: ServerResponse,
    claims: SessionClaims,
  ) {
    const route = (Object.keys(INGEST_PATH_SEGMENTS) as IngestRoute[]).find(
      (r) => INGEST_PATH_SEGMENTS[r] === s[1],
    );
    if (route === undefined || s.length !== 2) throw notFound();
    const handler = options.ingest?.[route];
    if (!handler) throw new HttpError(501, "NOT_IMPLEMENTED", `ingest ${route} is not available`);
    // Browsers send text/plain and form types without a preflight; JSON routes refuse them.
    if (route !== "upload" && !isJsonContentType(req)) throw unsupportedType();
    const body = await readBody(req, INGEST_LIMITS[route]);
    const contentType = req.headers["content-type"];
    const response = await handler({
      route,
      workspaceId: workspace,
      session: humanSessionOf(claims),
      contentType: typeof contentType === "string" ? contentType : null,
      headers: ingestHeaders(req),
      body,
    });
    sendJson(res, response.status, response.body, response.headers);
  }

  async function dispatch(req: IncomingMessage, res: ServerResponse): Promise<void> {
    const method = req.method ?? "";
    if (
      method !== "GET" &&
      method !== "POST" &&
      method !== "DELETE" &&
      method !== "PATCH" &&
      method !== "PUT"
    ) {
      throw new HttpError(405, "METHOD_NOT_ALLOWED", "method not allowed");
    }
    const mutating = method !== "GET";
    const url = new URL(req.url ?? "/", "http://localhost");
    const s = url.pathname.split("/").filter((part) => part !== "");
    // PUT exists for one route only: a node's visibility (publish gate, #192).
    const visibilityRoute =
      s[0] === "v1" &&
      s[1] === "projects" &&
      s[3] === "nodes" &&
      s[5] === "visibility" &&
      s.length === 6;
    if (method === "PUT" && !visibilityRoute) {
      throw new HttpError(405, "METHOD_NOT_ALLOWED", "method not allowed");
    }
    const journalRoute = s[0] === "v1" && s[1] === "projects" && s[3] === "journal";
    // DELETE exists for two routes only: DELETE /v1/projects/:id and a journal entry. PATCH: a journal entry.
    if (
      (method === "DELETE" &&
        !(
          (s[0] === "v1" && s[1] === "projects" && s.length === 3) ||
          (journalRoute && s.length === 5)
        )) ||
      (method === "PATCH" && !(journalRoute && s.length === 5))
    ) {
      throw new HttpError(405, "METHOD_NOT_ALLOWED", "method not allowed");
    }
    // The two device calls come from a CLI (no Origin) and carry no cookie, so cross-site
    // protection does not apply; every other route, including the device session calls, keeps it.
    const deviceCall =
      mutating && s[0] === "v1" && s[1] === "device" && s.length === 3 ? s[2] : undefined;
    const openDeviceCall = deviceCall === "code" || deviceCall === "token";
    if (!openDeviceCall && checkCrossSite(req, mutating, allowedOrigins) !== "ok") {
      throw new HttpError(403, "CROSS_SITE_REJECTED", "cross-site request refused");
    }
    if (s[0] !== "v1") throw notFound();
    if (deviceCall === "code") return deviceStart(req, res);
    if (deviceCall === "token") return deviceToken(req, res);

    if (mutating && s[1] === "dev" && s[2] === "session" && s.length === 3) {
      return postDevSession(req, res);
    }
    if (s[1] === "auth" && s.length === 3) {
      if (!mutating && s[2] === "config") {
        if (!options.auth) throw notFound();
        sendJson(res, 200, {
          supabase_url: options.auth.publicConfig.supabaseUrl,
          publishable_key: options.auth.publicConfig.publishableKey,
          email_signin: options.auth.publicConfig.emailSignIn,
          dev_login: options.devMintToken !== undefined,
        });
        return;
      }
      if (mutating && s[2] === "session") return postAuthSession(req, res);
    }

    const claims = authenticate(req);
    if (mutating) requireCsrf(req, claims);

    if (!mutating && s[1] === "session" && s.length === 2) {
      const profile = options.auth ? await accounts.profile(claims.principal_id) : null;
      sendJson(res, 200, {
        principal_id: claims.principal_id,
        session_id: claims.session_id,
        expires_at: claims.expires_at,
        csrf_token: csrfTokenFor(key, claims.session_id),
        email: profile?.email ?? null,
        display_name: profile?.display_name ?? null,
      });
      return;
    }
    if (mutating && s[1] === "projects" && s.length === 2) {
      if (!isJsonContentType(req)) throw unsupportedType();
      const input = parseProjectRequest(parseJson(await readBody(req, INGEST_URL_BODY_MAX_BYTES)));
      sendJson(res, 201, await projects.create(claims.principal_id, input), {
        "cache-control": "no-store",
      });
      return;
    }
    // Owner-only lifecycle (#92): session + CSRF only; the database checks ownership.
    if (s[1] === "projects" && s[2] !== undefined) {
      const lifecycle =
        method === "DELETE" && s.length === 3
          ? "delete"
          : method === "POST" && s.length === 4 && (s[3] === "archive" || s[3] === "restore")
            ? s[3]
            : undefined;
      if (lifecycle !== undefined) {
        const project = uuidSegment(s[2], "project id");
        const actor = claims.principal_id;
        if (lifecycle === "delete") {
          if (!isJsonContentType(req)) throw unsupportedType();
          const name = parseDeleteRequest(
            parseJson(await readBody(req, DELETE_CONFIRM_BODY_MAX_BYTES)),
          );
          await projects.delete(actor, project, name);
        } else if (lifecycle === "archive") await projects.archive(actor, project);
        else await projects.restore(actor, project);
        sendJson(res, 200, { ok: true });
        return;
      }
    }
    // Settings (2026-11-22): session + CSRF only (no bearer path); the database checks roles and state.
    if (method === "POST" && s[1] === "account" && s[2] === "display-name" && s.length === 3) {
      if (!isJsonContentType(req)) throw unsupportedType();
      const name = parseDisplayNameRequest(
        parseJson(await readBody(req, INGEST_URL_BODY_MAX_BYTES)),
      );
      sendJson(res, 200, {
        display_name: await projects.setDisplayName(claims.principal_id, name),
      });
      return;
    }
    if (
      method === "POST" &&
      s[1] === "projects" &&
      s.length === 4 &&
      (s[3] === "rename" || s[3] === "visibility")
    ) {
      const project = uuidSegment(s[2], "project id");
      if (!isJsonContentType(req)) throw unsupportedType();
      const body = parseJson(await readBody(req, INGEST_URL_BODY_MAX_BYTES));
      if (s[3] === "rename") {
        const title = await projects.rename(claims.principal_id, project, parseRenameRequest(body));
        sendJson(res, 200, { title });
      } else {
        const visibility = await projects.setVisibility(
          claims.principal_id,
          project,
          parseVisibilityRequest(body),
        );
        sendJson(res, 200, { visibility });
      }
      return;
    }
    if (visibilityRoute && method === "PUT") {
      if (!isJsonContentType(req)) throw unsupportedType();
      const input = jsonObject(parseJson(await readBody(req, INGEST_URL_BODY_MAX_BYTES)));
      try {
        sendJson(
          res,
          200,
          await nodeVisibility.set(
            { kind: "human", id: claims.principal_id },
            uuidSegment(s[2], "project id"),
            s[4] ?? "",
            input["public"],
          ),
          { "cache-control": "no-store" },
        );
      } catch (error) {
        if (error instanceof AccessError) throw journalError(error);
        throw error;
      }
      return;
    }
    if (journalRoute) {
      return projectJournal(
        uuidSegment(s[2], "project id"),
        s.slice(4),
        method,
        url,
        req,
        res,
        claims,
      );
    }
    if (s[1] === "device") return deviceSession(s.slice(2), req, res, claims, mutating);
    if (s[1] === "oauth") return oauthSession(s.slice(2), req, res, claims, mutating);
    if (s[1] === "projects" && s[3] === "tokens") {
      return projectTokens(uuidSegment(s[2], "project id"), s.slice(4), req, res, claims, mutating);
    }
    if (s[1] === "projects" && s.length >= 4) {
      return projectMembers(
        uuidSegment(s[2], "project id"),
        s.slice(3),
        req,
        res,
        claims,
        mutating,
      );
    }
    if (mutating && s[1] === "session" && s[2] === "logout" && s.length === 3) {
      sendJson(res, 200, { ok: true }, { "set-cookie": clearSessionCookie(secureFor(req)) });
      return;
    }
    if (mutating && s[1] === "operations" && s.length === 2) return postOperation(req, res, claims);
    if (mutating && s[1] === "operations" && s[2] === "batch" && s.length === 3) {
      return postBatch(req, res, claims);
    }
    if (!mutating && s[1] === "workspaces" && s.length === 2) {
      pageParams(url, []);
      sendJson(res, 200, {
        workspace_ids: await memberWorkspaces(options.db, claims.principal_id),
      });
      return;
    }
    if (s[1] === "workspaces" && s[2] !== undefined && s.length >= 4) {
      const workspace = await requireMember(s[2], claims);
      const rest = s.slice(3);
      if (!mutating) return getWorkspaceRead(workspace, rest, url, res);
      if (rest[0] === "ingest") return postIngest(workspace, rest, req, res, claims);
    }
    throw notFound();
  }

  return createServer((req, res) => {
    dispatch(req, res).catch((error: unknown) => {
      if (res.headersSent) {
        res.destroy();
        return;
      }
      if (error instanceof HttpError) {
        sendError(res, error);
        return;
      }
      // Backstop from the database guard (migration 015) when a write races an archive.
      if (isProjectArchived(error)) {
        sendError(res, new HttpError(409, "PROJECT_ARCHIVED", "project is archived"));
        return;
      }
      // Never echo internal error text: it can carry connection strings or request data.
      sendError(res, new HttpError(500, "INTERNAL", "internal error"));
    });
  });
}
