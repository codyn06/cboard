import { createHash } from "node:crypto";
import { isUuidV7, type HumanSession, type Uuid } from "@cboard/contracts";
import type { IngestRequest as CoreRequest, IngestResult } from "@cboard/ingest";
import { receiptStatus } from "./server.js";
import type {
  IngestHandler,
  IngestHandlers,
  IngestRequest,
  IngestResponse,
  IngestRoute,
} from "./ingest-seam.js";

/** What the adapter needs from @cboard/ingest: an IngestionService satisfies it. */
export interface IngestPort {
  ingest(session: HumanSession, request: CoreRequest): Promise<IngestResult>;
}

const MAX_KEY_CHARS = 255;
const COMMON = [
  "client_request_id",
  "operation_id",
  "source_id",
  "snapshot_id",
  "expected_source_revision",
  "rights",
  "retention_notes",
] as const;
const FIELDS: Record<Exclude<IngestRoute, "upload">, readonly string[]> = {
  url: [...COMMON, "url"],
  doi: [...COMMON, "doi"],
  paste: [...COMMON, "text", "filename", "media_type", "raw_sha256"],
};

const invalid = (message: string): IngestResponse => ({
  status: 400,
  body: { status: "rejected", code: "INVALID_REQUEST", message },
});

interface Ids {
  key: string;
  operation_id: Uuid;
  source_id: Uuid;
  snapshot_id: Uuid;
  expected_source_revision: number | null;
  rights: string | undefined;
  retention_notes: string | null;
}

type Fields = Record<string, unknown>;

/**
 * The client supplies every identifier. They are validated and passed through
 * unchanged: this adapter never mints, replaces, or regenerates an id or key, so a retry
 * of the same request is the same request to the ingestion ledger.
 */
function readIds(f: Fields): Ids | string {
  const key = f["client_request_id"];
  if (typeof key !== "string" || key.length < 1 || key.length > MAX_KEY_CHARS) {
    return `client_request_id must be a string of 1 to ${String(MAX_KEY_CHARS)} characters`;
  }
  const ids: Partial<Record<"operation_id" | "source_id" | "snapshot_id", Uuid>> = {};
  for (const name of ["operation_id", "source_id", "snapshot_id"] as const) {
    const value = f[name];
    if (!isUuidV7(value)) return `${name} must be a UUID`;
    ids[name] = value;
  }
  const revision = f["expected_source_revision"] ?? null;
  if (revision !== null && (!Number.isInteger(revision) || (revision as number) < 1)) {
    return "expected_source_revision must be a positive integer";
  }
  const rights = f["rights"];
  const retention = f["retention_notes"] ?? null;
  if (rights !== undefined && typeof rights !== "string") return "rights must be a string";
  if (retention !== null && typeof retention !== "string") {
    return "retention_notes must be a string";
  }
  return {
    key,
    operation_id: ids.operation_id as Uuid,
    source_id: ids.source_id as Uuid,
    snapshot_id: ids.snapshot_id as Uuid,
    expected_source_revision: revision as number | null,
    rights,
    retention_notes: retention,
  };
}

function optionalString(f: Fields, name: string): string | null | undefined {
  const value = f[name];
  if (value === undefined || value === null) return null;
  return typeof value === "string" ? value : undefined;
}

function jsonFields(route: Exclude<IngestRoute, "upload">, body: Buffer): Fields | string {
  let parsed: unknown;
  try {
    parsed = JSON.parse(body.toString("utf8"));
  } catch {
    return "request body is not valid JSON";
  }
  if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) {
    return "request body must be a JSON object";
  }
  const unknown = Object.keys(parsed).find((name) => !FIELDS[route].includes(name));
  return unknown === undefined ? (parsed as Fields) : `unknown field ${unknown}`;
}

const UPLOAD_HEADERS: Record<string, string> = {
  client_request_id: "x-cboard-client-request-id",
  operation_id: "x-cboard-operation-id",
  source_id: "x-cboard-source-id",
  snapshot_id: "x-cboard-snapshot-id",
  expected_source_revision: "x-cboard-expected-source-revision",
  rights: "x-cboard-rights",
  retention_notes: "x-cboard-retention-notes",
  raw_sha256: "x-cboard-raw-sha256",
};

const SHA256_HEX = /^[0-9a-f]{64}$/;

/**
 * A caller-asserted raw hash is a claim, never proof (INV-22): the server hashes the bytes it
 * received and refuses a mismatch. The stored hash is always the server's own computation.
 */
function checkAssertedHash(f: Fields, body: Buffer): IngestResponse | null {
  const asserted = f["raw_sha256"];
  if (asserted === undefined || asserted === null) return null;
  if (typeof asserted !== "string" || !SHA256_HEX.test(asserted)) {
    return invalid("raw_sha256 must be 64 lowercase hex digits");
  }
  if (createHash("sha256").update(body).digest("hex") !== asserted) {
    return {
      status: 422,
      body: {
        status: "rejected",
        code: "RAW_HASH_MISMATCH",
        message: "raw_sha256 does not match the received content",
      },
    };
  }
  return null;
}

/** Upload metadata travels in headers; the body is the raw file bytes. */
function uploadFields(headers: Readonly<Record<string, string | undefined>>): Fields {
  const f: Fields = {};
  for (const [field, header] of Object.entries(UPLOAD_HEADERS)) {
    const value = headers[header];
    if (value === undefined) continue;
    f[field] = field === "expected_source_revision" ? Number(value) : value;
  }
  return f;
}

function decodeFilename(raw: string | undefined): string | null | undefined {
  if (raw === undefined) return null;
  try {
    return decodeURIComponent(raw);
  } catch {
    return undefined;
  }
}

function buildCore(request: IngestRequest): CoreRequest | IngestResponse {
  const { route, workspaceId, body } = request;
  let fields: Fields;
  if (route === "upload") {
    fields = uploadFields(request.headers);
  } else {
    const parsed = jsonFields(route, body);
    if (typeof parsed === "string") return invalid(parsed);
    fields = parsed;
  }
  const ids = readIds(fields);
  if (typeof ids === "string") return invalid(ids);
  const base = {
    workspace_id: workspaceId,
    idempotency_key: ids.key,
    operation_id: ids.operation_id,
    source_id: ids.source_id,
    snapshot_id: ids.snapshot_id,
    expected_source_revision: ids.expected_source_revision,
    ...(ids.rights === undefined ? {} : { rights: ids.rights }),
    retention_notes: ids.retention_notes,
  };
  if (route === "url" || route === "doi") {
    const value = fields[route];
    if (typeof value !== "string") return invalid(`${route} must be a string`);
    return { ...base, mode: route, value };
  }
  if (route === "paste") {
    const text = fields["text"];
    const filename = optionalString(fields, "filename");
    const mediaType = optionalString(fields, "media_type");
    if (typeof text !== "string") return invalid("text must be a string");
    if (filename === undefined || mediaType === undefined) {
      return invalid("filename and media_type must be strings");
    }
    const bytes = Buffer.from(text, "utf8");
    const mismatch = checkAssertedHash(fields, bytes);
    if (mismatch !== null) return mismatch;
    return { ...base, mode: "text", body: bytes, filename, media_type: mediaType };
  }
  const filename = decodeFilename(request.headers["x-cboard-filename"]);
  if (filename === undefined) return invalid("x-cboard-filename is not valid percent-encoding");
  const mismatch = checkAssertedHash(fields, body);
  if (mismatch !== null) return mismatch;
  return {
    ...base,
    mode: "upload",
    body,
    filename,
    media_type: request.contentType,
  };
}

/**
 * Faithful mapping of ingestion outcomes. The body is always `{status, ...}`; a terminal
 * refusal is never a 2xx, and retryable states carry `retryable: true` plus Retry-After.
 * Only codes and fixed or credential-free messages from the ingestion layer are returned.
 */
export function ingestResultResponse(result: IngestResult): IngestResponse {
  switch (result.status) {
    case "incorporated":
      return { status: 200, body: { status: "incorporated", receipt: result.receipt } };
    case "not_incorporated":
      return {
        status: receiptStatus(result.receipt),
        body: { status: "not_incorporated", receipt: result.receipt, matches: result.matches },
      };
    case "failed":
      return {
        status: 422,
        body: { status: "failed", failure: result.failure, retryable: false },
      };
    case "rejected":
      return {
        status:
          result.code === "UNAUTHENTICATED" ? 403 : result.code === "INVALID_REQUEST" ? 400 : 409,
        body: { status: "rejected", code: result.code, message: result.message },
      };
    case "not_submitted":
      return {
        status: 403,
        body: { status: "not_submitted", code: result.code, retryable: false },
      };
    case "in_progress":
      return {
        status: 409,
        body: { status: "in_progress", retryable: true },
        headers: { "retry-after": "1" },
      };
    case "pending_retry":
      return {
        status: 503,
        body: { status: "pending_retry", operation_id: result.operation_id, retryable: true },
        headers: { "retry-after": "1" },
      };
  }
}

/** Registers every ingest route against one IngestionService (or compatible port). */
export function createIngestHandlers(port: IngestPort): IngestHandlers {
  const handler: IngestHandler = async (request) => {
    const core = buildCore(request);
    if ("status" in core && "body" in core) return core;
    return ingestResultResponse(await port.ingest(request.session, core));
  };
  return { url: handler, doi: handler, paste: handler, upload: handler };
}
