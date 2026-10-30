import {
  RAW_CONTENT_MAX_BYTES,
  TRANSIENT_REASON_CODES,
  type AcceptedReceipt,
  type ConflictedReceipt,
  type HumanSession,
  type IngestFailureCode,
  type IngestFingerprintInput,
  type OperationEnvelope,
  type Receipt,
  type RejectedReceipt,
  type SourceMatch,
  type Uuid,
} from "@cboard/contracts";
import { digestOf, sha256 } from "@cboard/operation-service";
import type { Db } from "@cboard/postgres";
import { randomUUID, createHash } from "node:crypto";
import { FetchFailure, safeFetch, type FetchPolicy } from "./fetch.js";
import { InvalidLocator, checkedDoi, locatorUrl } from "./locator.js";
import {
  PARSER_VERSION,
  ParseFailure,
  parseHtml,
  parsePlainText,
  type ParsedDocument,
} from "./parse.js";

export interface IngestRequest {
  workspace_id: Uuid;
  /** Scoped to (workspace, principal): the same key from another principal is another request. */
  idempotency_key: string;
  /** Client-generated record ids, fixed per request so the fingerprint is reproducible. */
  operation_id: Uuid;
  source_id: Uuid;
  snapshot_id: Uuid;
  mode: "url" | "doi" | "text" | "upload";
  /** The URL (mode url) or DOI (mode doi). */
  value?: string | null;
  /** Pasted text (UTF-8) or uploaded bytes. */
  body?: Buffer | null;
  filename?: string | null;
  media_type?: string | null;
  /** Set to add a snapshot to an existing source (the explicit new-snapshot flow). */
  expected_source_revision?: number | null;
  rights?: string;
  retention_notes?: string | null;
}

export interface StoredFailure {
  code: IngestFailureCode;
  message: string;
  status: number | null;
}

export type IngestResult =
  /** AddSource ACCEPTED: the source and snapshot are in the graph. */
  | { status: "incorporated"; receipt: AcceptedReceipt }
  /** The operation produced a terminal REJECTED/CONFLICTED receipt; nothing was incorporated. */
  | {
      status: "not_incorporated";
      receipt: RejectedReceipt | ConflictedReceipt;
      matches: SourceMatch[];
    }
  /** Fetch or parse failed before freezing; the stored failure is final for this key. */
  | { status: "failed"; failure: StoredFailure }
  /** The request was refused before any ledger row or fetch. */
  | {
      status: "rejected";
      code: "UNAUTHENTICATED" | "INVALID_REQUEST" | "IDEMPOTENCY_KEY_REUSED";
      message: string;
    }
  /**
   * Membership was lost between the request check and the commit, so nothing was submitted
   * and no receipt exists. Terminal for now and distinct from every retryable outcome. The
   * frozen input is kept: if the human is re-added, the same key resubmits it unchanged.
   */
  | { status: "not_submitted"; code: "MEMBERSHIP_LOST" }
  /** Another worker holds an unexpired lease for this key. */
  | { status: "in_progress" }
  /** Frozen and not yet decided: submit again with the same key. */
  | { status: "pending_retry"; operation_id: Uuid };

/**
 * The trusted ingestion ingress of the operation service. Distinct from the public
 * submitAsHuman: only this one accepts the server-attested snapshot fields the ingestion
 * service produces (retrieval locator, structure, parse issues, raw-bytes digest).
 */
export interface HumanSubmitter {
  submitIngestedAsHuman(raw: unknown, session: HumanSession): Promise<Receipt>;
}

/** Test seams that run at the lifecycle's crash points. */
export interface IngestHooks {
  afterClaim?(): Promise<void> | void;
  beforeFreeze?(): Promise<void> | void;
  afterFreeze?(): Promise<void> | void;
  afterSubmit?(): Promise<void> | void;
}

export interface IngestOptions {
  db: Db;
  submitter: HumanSubmitter;
  fetchPolicy?: Partial<FetchPolicy>;
  /** DOI resolver base; defaults to https://doi.org/. */
  doiBase?: string;
  leaseMs?: number;
  hooks?: IngestHooks;
  now?: () => Date;
}

interface LedgerRow {
  state: "claimed" | "frozen" | "committed" | "failed";
  request_fingerprint: string;
  operation_id: Uuid;
  lease_token: string | null;
  lease_expires_at: Date | null;
  frozen_envelope: unknown;
  failure: StoredFailure | null;
}

const DEFAULT_LEASE_MS = 60_000;
const MAX_KEY_CHARS = 255;

interface Content {
  raw: Buffer;
  document: ParsedDocument;
  mediaType: string;
  locator: { kind: "url" | "file" | "text"; value: string };
  doi: string | null;
  snapshotLocator: Record<string, unknown>;
}

/**
 * Source ingestion: verifies the human, claims an idempotent ledger row, fetches and parses
 * (the only phase that can fail terminally), freezes the finished AddSource envelope, then
 * submits it through the single operation pipeline (INV-16). Once frozen the input is never
 * re-fetched or replaced; the terminal operation receipt is the authority on the outcome.
 */
export class IngestionService {
  private readonly leaseMs: number;
  private readonly now: () => Date;

  constructor(private readonly options: IngestOptions) {
    this.leaseMs = options.leaseMs ?? DEFAULT_LEASE_MS;
    this.now = options.now ?? (() => new Date());
  }

  async ingest(session: HumanSession, request: IngestRequest): Promise<IngestResult> {
    const { db } = this.options;
    const member = await db.tx("READ COMMITTED", (tx) =>
      tx.isMember(request.workspace_id, session.principal_id, "human"),
    );
    if (!member) {
      return reject("UNAUTHENTICATED", "the session principal is not a member of the workspace");
    }
    const invalid = this.validate(request);
    if (invalid !== null) return reject("INVALID_REQUEST", invalid);

    const principal = session.principal_id;
    const fingerprint = fingerprintOf(request, principal);
    const row = await this.claim(request, principal, fingerprint);
    if (row.state === "mismatch") {
      return reject(
        "IDEMPOTENCY_KEY_REUSED",
        "this idempotency key was used for a different request",
      );
    }
    if (row.state === "busy") return { status: "in_progress" };
    if (row.state === "failed") {
      return { status: "failed", failure: row.failure ?? unknownFailure() };
    }
    if (row.state === "committed") {
      return this.reportCommitted(request, principal, row.operation_id);
    }
    let envelope: OperationEnvelope;
    if (row.state === "claimed") {
      await this.options.hooks?.afterClaim?.();
      const frozen = await this.acquire(request, principal, row.lease);
      if (frozen.kind !== "frozen") return frozen.result;
      envelope = frozen.envelope;
    } else {
      envelope = row.envelope;
    }
    return this.submit(session, request, envelope);
  }

  private validate(request: IngestRequest): string | null {
    if (request.idempotency_key === "" || request.idempotency_key.length > MAX_KEY_CHARS) {
      return "idempotency_key must be 1 to 255 characters";
    }
    const revision = request.expected_source_revision ?? null;
    if (revision !== null && (!Number.isInteger(revision) || revision < 1)) {
      return "expected_source_revision must be a positive integer";
    }
    try {
      if (request.mode === "url") locatorUrl(request.value ?? "");
      else if (request.mode === "doi") checkedDoi(request.value ?? "");
      else if (request.body == null || request.body.length === 0) return "a body is required";
      else if (request.body.length > RAW_CONTENT_MAX_BYTES) return "the body is too large";
    } catch (error) {
      if (error instanceof InvalidLocator) return error.message;
      throw error;
    }
    return null;
  }

  private async claim(
    request: IngestRequest,
    principal: Uuid,
    fingerprint: string,
  ): Promise<
    | { state: "mismatch" }
    | { state: "busy" }
    | { state: "failed"; failure: StoredFailure | null }
    | { state: "committed"; operation_id: Uuid }
    | { state: "frozen"; envelope: OperationEnvelope }
    | { state: "claimed"; lease: string }
  > {
    const pool = this.options.db.pool;
    const lease = randomUUID();
    const key = [request.workspace_id, principal, request.idempotency_key];
    const inserted = await pool.query(
      `INSERT INTO ingestion_requests
         (workspace_id, principal_id, idempotency_key, request_fingerprint, operation_id, state,
          lease_token, lease_expires_at)
       VALUES ($1, $2, $3, $4, $5, 'claimed', $6, now() + $7 * interval '1 millisecond')
       ON CONFLICT DO NOTHING`,
      [...key, fingerprint, request.operation_id, lease, this.leaseMs],
    );
    if (inserted.rowCount === 1) return { state: "claimed", lease };
    const found = await pool.query<LedgerRow>(
      `SELECT state, request_fingerprint, operation_id, lease_token, lease_expires_at,
              frozen_envelope, failure
       FROM ingestion_requests
       WHERE workspace_id = $1 AND principal_id = $2 AND idempotency_key = $3`,
      key,
    );
    const row = found.rows[0];
    if (!row) return { state: "busy" };
    if (row.request_fingerprint !== fingerprint) return { state: "mismatch" };
    if (row.state === "failed") return { state: "failed", failure: row.failure };
    if (row.state === "committed") return { state: "committed", operation_id: row.operation_id };
    if (row.state === "frozen") {
      return { state: "frozen", envelope: row.frozen_envelope as OperationEnvelope };
    }
    // Claimed by someone: take over only an expired lease, and only one taker can win.
    const taken = await pool.query(
      `UPDATE ingestion_requests
       SET lease_token = $4, lease_expires_at = now() + $5 * interval '1 millisecond',
           updated_at = now()
       WHERE workspace_id = $1 AND principal_id = $2 AND idempotency_key = $3
         AND state = 'claimed' AND lease_token = $6 AND lease_expires_at <= now()`,
      [...key, lease, this.leaseMs, row.lease_token],
    );
    return taken.rowCount === 1 ? { state: "claimed", lease } : { state: "busy" };
  }

  private async acquire(
    request: IngestRequest,
    principal: Uuid,
    lease: string,
  ): Promise<
    { kind: "frozen"; envelope: OperationEnvelope } | { kind: "stop"; result: IngestResult }
  > {
    const pool = this.options.db.pool;
    const key = [request.workspace_id, principal, request.idempotency_key];
    let content: Content;
    try {
      content = await this.load(request);
    } catch (error) {
      const failure = toFailure(error);
      const stored = await pool.query(
        `UPDATE ingestion_requests
         SET state = 'failed', failure = $4, lease_token = NULL, lease_expires_at = NULL,
             updated_at = now()
         WHERE workspace_id = $1 AND principal_id = $2 AND idempotency_key = $3
           AND state = 'claimed' AND lease_token = $5`,
        [...key, JSON.stringify(failure), lease],
      );
      return stored.rowCount === 1
        ? { kind: "stop", result: { status: "failed", failure } }
        : { kind: "stop", result: { status: "in_progress" } };
    }
    await this.options.hooks?.beforeFreeze?.();
    const envelope = this.envelope(request, principal, content);
    const frozen = await pool.query(
      `UPDATE ingestion_requests
       SET state = 'frozen', frozen_envelope = $4, frozen_raw_content = $5,
           lease_token = NULL, lease_expires_at = NULL, updated_at = now()
       WHERE workspace_id = $1 AND principal_id = $2 AND idempotency_key = $3
         AND state = 'claimed' AND lease_token = $6`,
      [...key, JSON.stringify(envelope), content.raw, lease],
    );
    // A lost lease means another worker owns this request; it must not submit twice.
    if (frozen.rowCount !== 1) return { kind: "stop", result: { status: "in_progress" } };
    await this.options.hooks?.afterFreeze?.();
    return { kind: "frozen", envelope };
  }

  private async load(request: IngestRequest): Promise<Content> {
    const policy = this.options.fetchPolicy ?? {};
    if (request.mode === "url" || request.mode === "doi") {
      let target: string;
      let doi: string | null = null;
      let locatorValue: string;
      if (request.mode === "doi") {
        const checked = checkedDoi(request.value ?? "");
        doi = checked.doi;
        locatorValue = checked.url;
        target = this.options.doiBase
          ? checked.url.replace("https://doi.org/", this.options.doiBase)
          : checked.url;
      } else {
        locatorValue = locatorUrl(request.value ?? "").href;
        target = locatorValue;
      }
      const fetched = await safeFetch(target, policy);
      const document = this.parse(fetched.body, fetched.contentType);
      return {
        raw: fetched.body,
        document,
        mediaType: fetched.contentType,
        locator: { kind: "url", value: locatorValue },
        doi,
        snapshotLocator: {
          kind: "url",
          value: locatorValue,
          final_url: fetched.finalUrl === target ? null : fetched.finalUrl,
          status: fetched.status,
          content_type: fetched.contentType,
          fetched_at: this.now().toISOString(),
        },
      };
    }
    const raw = request.body as Buffer;
    if (request.mode === "text") {
      const document = parsePlainText(raw, "utf-8");
      const value = `text:${sha256Bytes(raw).slice(0, 16)}`;
      return {
        raw,
        document,
        mediaType: "text/plain",
        locator: { kind: "text", value },
        doi: null,
        snapshotLocator: { kind: "text", value },
      };
    }
    const filename = safeFilename(request.filename ?? "");
    const mediaType = uploadMedia(request.media_type ?? "", filename);
    const document = this.parse(raw, mediaType);
    return {
      raw,
      document,
      mediaType,
      locator: { kind: "file", value: filename },
      doi: null,
      snapshotLocator: { kind: "file", value: filename, content_type: mediaType },
    };
  }

  private parse(raw: Buffer, mediaType: string): ParsedDocument {
    if (mediaType === "text/html" || mediaType === "application/xhtml+xml") {
      return parseHtml(raw, null);
    }
    if (mediaType === "text/plain") return parsePlainText(raw, null);
    throw new FetchFailure("UNSUPPORTED_MEDIA", "only HTML and plain text are supported");
  }

  private envelope(request: IngestRequest, principal: Uuid, content: Content): OperationEnvelope {
    const existing = request.expected_source_revision ?? null;
    const rights = request.rights ?? "unspecified";
    return {
      operation_id: request.operation_id,
      workspace_id: request.workspace_id,
      name: "AddSource",
      actor: { kind: "human", id: principal, job_id: null },
      on_behalf_of: principal,
      authz_context: { action: "apply", policy_ref: null, approval_id: null, grant_ref: null },
      targets: [
        { kind: "SourceSnapshot", id: request.snapshot_id, expected_revision: null },
        { kind: "Source", id: request.source_id, expected_revision: existing },
      ],
      causation: { job_id: null, operation_id: null },
      idempotency_key: request.idempotency_key,
      lease: null,
      payload: {
        source_id: request.source_id,
        snapshot_id: request.snapshot_id,
        ...(existing === null ? {} : { expected_source_revision: existing }),
        source: {
          locator: content.locator,
          identifiers: { doi: content.doi, arxiv: null },
          rights,
          retention_notes: request.retention_notes ?? null,
        },
        snapshot: {
          retrieved_at: this.now().toISOString(),
          parser_version: PARSER_VERSION,
          rights,
          retention_notes: request.retention_notes ?? null,
          media_type: content.mediaType,
          text: content.document.text,
          content_hash: sha256(content.document.text),
          raw_sha256: sha256Bytes(content.raw),
          locator: content.snapshotLocator,
          structure: content.document.structure,
          parse_issues: content.document.issues,
        },
      },
    };
  }

  private async submit(
    session: HumanSession,
    request: IngestRequest,
    envelope: OperationEnvelope,
  ): Promise<IngestResult> {
    let receipt: Receipt;
    try {
      receipt = await this.options.submitter.submitIngestedAsHuman(envelope, session);
    } catch {
      // Infrastructure failure: the row stays frozen so the same request can be resubmitted.
      return { status: "pending_retry", operation_id: envelope.operation_id };
    }
    await this.options.hooks?.afterSubmit?.();
    if (await this.lostMembership(receipt, request, session.principal_id)) {
      // No receipt was written for a non-member (AI-17), so the ledger must not claim one.
      return { status: "not_submitted", code: "MEMBERSHIP_LOST" };
    }
    if (
      receipt.outcome === "CONFLICTED" &&
      (TRANSIENT_REASON_CODES as readonly string[]).includes(receipt.reason_code)
    ) {
      return { status: "pending_retry", operation_id: envelope.operation_id };
    }
    await this.options.db.pool.query(
      `UPDATE ingestion_requests SET state = 'committed', updated_at = now()
       WHERE workspace_id = $1 AND principal_id = $2 AND idempotency_key = $3
         AND state = 'frozen'`,
      [request.workspace_id, session.principal_id, request.idempotency_key],
    );
    return resultOf(receipt);
  }

  /** True when the operation was refused for a reason the current membership state explains. */
  private async lostMembership(
    receipt: Receipt,
    request: IngestRequest,
    principal: Uuid,
  ): Promise<boolean> {
    if (
      receipt.outcome !== "REJECTED" ||
      (receipt.reason_code !== "UNAUTHENTICATED" && receipt.reason_code !== "NOT_VISIBLE")
    ) {
      return false;
    }
    const member = await this.options.db.tx("READ COMMITTED", (tx) =>
      tx.isMember(request.workspace_id, principal, "human"),
    );
    return !member;
  }

  private async reportCommitted(
    request: IngestRequest,
    principal: Uuid,
    operationId: Uuid,
  ): Promise<IngestResult> {
    // Membership and the cached receipt are read in one transaction: a cached outcome is never
    // replayed to someone who has lost access, even between the request check and this read.
    const stored = await this.options.db.tx("READ COMMITTED", async (tx) =>
      (await tx.isMember(request.workspace_id, principal, "human"))
        ? tx.findOperationByKey(request.workspace_id, principal, request.idempotency_key)
        : "lost",
    );
    if (stored === "lost") return { status: "not_submitted", code: "MEMBERSHIP_LOST" };
    if (!stored || stored.operation_id !== operationId) {
      return { status: "pending_retry", operation_id: operationId };
    }
    return resultOf(stored.receipt as unknown as Receipt);
  }
}

function resultOf(receipt: Receipt): IngestResult {
  if (receipt.outcome === "ACCEPTED") return { status: "incorporated", receipt };
  const matches =
    receipt.outcome === "CONFLICTED"
      ? receipt.duplicate
        ? [receipt.duplicate]
        : []
      : (receipt.identity_conflicts ?? []);
  return { status: "not_incorporated", receipt, matches };
}

function reject(
  code: "UNAUTHENTICATED" | "INVALID_REQUEST" | "IDEMPOTENCY_KEY_REUSED",
  message: string,
): IngestResult {
  return { status: "rejected", code, message };
}

function unknownFailure(): StoredFailure {
  return { code: "PARSE_FAILED", message: "the failure record is missing", status: null };
}

function toFailure(error: unknown): StoredFailure {
  if (error instanceof FetchFailure) {
    return { code: error.code, message: error.message, status: error.status };
  }
  if (error instanceof ParseFailure) {
    return { code: "PARSE_FAILED", message: error.message, status: null };
  }
  if (error instanceof InvalidLocator) {
    return { code: "FETCH_BLOCKED", message: error.message, status: null };
  }
  throw error;
}

function sha256Bytes(bytes: Buffer): string {
  return createHash("sha256").update(bytes).digest("hex");
}

/** Fingerprint of everything that makes two requests "the same"; credentials only as a hash. */
export function fingerprintOf(request: IngestRequest, principal: Uuid): string {
  const input: IngestFingerprintInput = {
    workspace_id: request.workspace_id,
    principal_id: principal,
    mode: request.mode,
    value: request.value ?? null,
    body_sha256: request.body ? sha256Bytes(request.body) : null,
    filename: request.filename ?? null,
    media_type: request.media_type ?? null,
    operation_id: request.operation_id,
    source_id: request.source_id,
    snapshot_id: request.snapshot_id,
    expected_source_revision: request.expected_source_revision ?? null,
  };
  return digestOf(input);
}

function safeFilename(raw: string): string {
  const base = raw.split(/[\\/]/).pop() ?? "";
  const cleaned = base
    .replace(/\p{Cc}/gu, "")
    .trim()
    .slice(0, 255);
  return cleaned === "" ? "upload" : cleaned;
}

function uploadMedia(declared: string, filename: string): string {
  const type = declared.split(";")[0]?.trim().toLowerCase() ?? "";
  if (type === "text/html" || type === "application/xhtml+xml" || type === "text/plain")
    return type;
  if (type === "" || type === "application/octet-stream") {
    if (/\.html?$/i.test(filename)) return "text/html";
    if (/\.txt$/i.test(filename)) return "text/plain";
  }
  throw new FetchFailure("UNSUPPORTED_MEDIA", "only HTML and plain text uploads are supported");
}
