/**
 * Board sync wire protocol shared by the sync server (T4) and the Excalidraw client binding
 * (T5). Design: docs/research/canvas-and-collaboration.md section 5.4 (ws relay + Postgres
 * element rows), D-21 (every ops batch acknowledged per element), human wins exact ties.
 *
 * Connection: `GET /ws/boards/{boardId}` upgraded on the API server; session cookie plus
 * Origin allowlist, or anonymous read for public projects. Agents never get a socket: they
 * write AI boards through the HTTP/MCP path (T7). Image bytes travel over HTTP
 * (`PUT /v1/boards/{boardId}/files/{sha256}`), never over the socket; elements reference
 * them by `fileId` = sha256.
 *
 * Flow: client sends `hello{lastSeq}` → server replies `snapshot` (lastSeq null, too old or
 * compacted) or `snapshot` limited to elements with seq > lastSeq. Client sends `ops` batches
 * (~every BATCH_INTERVAL_MS); server answers each with one `ack` and broadcasts accepted
 * elements to other connections as `delta`. Unacknowledged elements are resent after
 * reconnect. `perm` is pushed when a connection's permission changes; revocation closes
 * with CLOSE.forbidden.
 */
import { z } from "zod";

export const PROTOCOL_VERSION = 1;
export const WS_PATH_PREFIX = "/ws/boards/";
export const BATCH_INTERVAL_MS = 40;

export const LIMITS = {
  /** Whole frame, UTF-8 bytes. */
  maxMessageBytes: 1024 * 1024,
  maxElementsPerOps: 200,
  /** Serialized element JSON; equals the whiteboard_elements.data CHECK in migration 007. */
  maxElementBytes: 262144,
  maxElementIdLength: 128,
  maxSelection: 2000,
  /** Owner decisions 2026-11-03 (whiteboard_files). */
  maxFileBytes: 5 * 1024 * 1024,
  projectFileQuotaBytes: 50 * 1024 * 1024,
  /** UI warning threshold from the T5 canvas gate. */
  elementWarningCount: 2000,
  /** Permission decisions are re-checked per ops batch, cached at most this long. */
  permissionRecheckMs: 5000,
  helloTimeoutMs: 10000,
} as const;

/** Permanent failures: accept the upgrade, then close (browsers hide upgrade status codes). */
export const CLOSE = {
  badRequest: 4400,
  unauthenticated: 4401,
  forbidden: 4403,
  boardNotFound: 4404,
  helloTimeout: 4408,
  tooLarge: 4413,
  rateLimited: 4429,
} as const;
export type CloseCode = (typeof CLOSE)[keyof typeof CLOSE];

export const Mode = z.enum(["read", "edit"]);
export type Mode = z.infer<typeof Mode>;
export const Surface = z.enum(["human", "ai"]);
export type Surface = z.infer<typeof Surface>;
export const AuthorKind = z.enum(["human", "agent"]);
export type AuthorKind = z.infer<typeof AuthorKind>;

const seq = z.number().int().nonnegative();

/**
 * An Excalidraw element as sent on the wire: required sync fields are checked, every other
 * field is preserved untouched. Element content is untrusted data; the server never trusts
 * `customData` for authorship (author metadata travels separately in `meta`).
 */
export const WireElement = z.looseObject({
  id: z.string().min(1).max(LIMITS.maxElementIdLength),
  type: z.string().min(1).max(64),
  version: z.number().int().min(1),
  versionNonce: z.number().int(),
  index: z.string().max(256).nullable(),
  isDeleted: z.boolean(),
});
export type WireElement = z.infer<typeof WireElement>;

/** Server-assigned author metadata per element id, never taken from the client payload. */
export const ElementMeta = z.object({
  authorKind: AuthorKind,
  lastEditorKind: AuthorKind,
  seq,
});
export type ElementMeta = z.infer<typeof ElementMeta>;
const MetaMap = z.record(z.string(), ElementMeta);

const Point = z.object({ x: z.number(), y: z.number() });

export const ClientMessage = z.discriminatedUnion("type", [
  z.object({
    type: z.literal("hello"),
    protocol: z.literal(PROTOCOL_VERSION),
    lastSeq: seq.nullable(),
  }),
  z.object({
    type: z.literal("ops"),
    clientOpId: z.string().min(1).max(64),
    elements: z.array(WireElement).min(1),
  }),
  z.object({
    type: z.literal("presence"),
    pointer: Point.nullable(),
    selection: z.array(z.string().max(LIMITS.maxElementIdLength)).max(LIMITS.maxSelection),
    tool: z.string().max(64).nullable(),
  }),
  z.object({ type: z.literal("ping") }),
]);
export type ClientMessage = z.infer<typeof ClientMessage>;

export const RejectReason = z.enum(["stale", "read_only", "invalid", "too_large", "rate_limited"]);
export type RejectReason = z.infer<typeof RejectReason>;

export const PresencePeer = z.object({
  connectionId: z.string().min(1).max(64),
  userId: z.string().nullable(),
  pointer: Point.nullable(),
  selection: z.array(z.string()),
  tool: z.string().nullable(),
});
export type PresencePeer = z.infer<typeof PresencePeer>;

export const ServerMessage = z.discriminatedUnion("type", [
  z.object({
    type: z.literal("snapshot"),
    protocol: z.literal(PROTOCOL_VERSION),
    boardId: z.string(),
    surface: Surface,
    mode: Mode,
    seq,
    elements: z.array(WireElement),
    meta: MetaMap,
  }),
  z.object({ type: z.literal("delta"), seq, elements: z.array(WireElement), meta: MetaMap }),
  z.object({
    type: z.literal("ack"),
    clientOpId: z.string(),
    /** Board seq after this batch was applied. */
    seq,
    /** `element` is present when the stored copy differs from what was sent (tie bump). */
    accepted: z.array(
      z.object({ id: z.string(), version: z.number().int(), element: WireElement.optional() }),
    ),
    /** The client adopts `current` (null when the element does not exist). */
    rejected: z.array(
      z.object({ id: z.string(), reason: RejectReason, current: WireElement.nullable() }),
    ),
  }),
  z.object({ type: z.literal("perm"), mode: Mode }),
  z.object({ type: z.literal("presence"), peers: z.array(PresencePeer) }),
  z.object({ type: z.literal("pong") }),
  /** Non-fatal notice; fatal errors close the socket with a CLOSE code. */
  z.object({ type: z.literal("error"), code: z.string().max(64), message: z.string().max(500) }),
]);
export type ServerMessage = z.infer<typeof ServerMessage>;

export type Parsed<T> = { ok: true; message: T } | { ok: false; close: CloseCode };

const encoder = new TextEncoder();
const byteLength = (text: string) => encoder.encode(text).length;

/** Validates one inbound frame on the server. Never throws. */
export function parseClientMessage(text: string): Parsed<ClientMessage> {
  if (text.length > LIMITS.maxMessageBytes || byteLength(text) > LIMITS.maxMessageBytes)
    return { ok: false, close: CLOSE.tooLarge };
  let value: unknown;
  try {
    value = JSON.parse(text);
  } catch {
    return { ok: false, close: CLOSE.badRequest };
  }
  if (isOps(value)) {
    if (value.elements.length > LIMITS.maxElementsPerOps)
      return { ok: false, close: CLOSE.tooLarge };
    if (value.elements.some((e) => byteLength(JSON.stringify(e)) > LIMITS.maxElementBytes))
      return { ok: false, close: CLOSE.tooLarge };
  }
  const result = ClientMessage.safeParse(value);
  return result.success
    ? { ok: true, message: result.data }
    : { ok: false, close: CLOSE.badRequest };
}

function isOps(value: unknown): value is { elements: unknown[] } {
  return (
    typeof value === "object" &&
    value !== null &&
    (value as { type?: unknown }).type === "ops" &&
    Array.isArray((value as { elements?: unknown }).elements)
  );
}

/** Validates one inbound frame on the client. Never throws. */
export function parseServerMessage(
  text: string,
): { ok: true; message: ServerMessage } | { ok: false } {
  try {
    const result = ServerMessage.safeParse(JSON.parse(text));
    return result.success ? { ok: true, message: result.data } : { ok: false };
  } catch {
    return { ok: false };
  }
}

export function encode(message: ClientMessage | ServerMessage): string {
  return JSON.stringify(message);
}

export type AcceptDecision = "accept" | "stale" | "duplicate";

/**
 * Per-element accept rule (research 5.4/6.3): no stored row or a higher version wins. On an
 * exact version tie a human write beats an agent write; same-kind ties fall back to
 * Excalidraw's deterministic rule (lower versionNonce wins); an identical pair is a duplicate
 * (an idempotent resend after reconnect, acknowledged as accepted). The server stores an
 * accepted tie as `stored.version + 1` (versions only increase, migration 007) and returns
 * the stored copy in `ack.accepted[].element`.
 */
export function decideAccept(
  stored: { version: number; versionNonce: number; lastEditorKind: AuthorKind } | null,
  incoming: { version: number; versionNonce: number },
  incomingKind: AuthorKind,
): AcceptDecision {
  if (!stored || incoming.version > stored.version) return "accept";
  if (incoming.version < stored.version) return "stale";
  if (incoming.versionNonce === stored.versionNonce) return "duplicate";
  if (incomingKind !== stored.lastEditorKind) return incomingKind === "human" ? "accept" : "stale";
  return incoming.versionNonce < stored.versionNonce ? "accept" : "stale";
}
