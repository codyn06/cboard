import { newId } from "@cboard/contracts";
import type { IngestAttempt } from "./http.js";

/**
 * One ingestion request as the human submitted it. Every identifier is chosen once, here, and a
 * retry reuses the draft unchanged, so the server ledger sees the same request (same client
 * request id, operation id, source id and snapshot id). Editing the input starts a new draft.
 */
export interface IngestDraft {
  client_request_id: string;
  operation_id: string;
  source_id: string;
  snapshot_id: string;
}

export function newIngestDraft(): IngestDraft {
  return {
    client_request_id: `web-ingest-${newId()}`,
    operation_id: newId(),
    source_id: newId(),
    snapshot_id: newId(),
  };
}

/** What the UI must say about an attempt. Each kind is shown differently on purpose. */
export type IngestView =
  | { kind: "incorporated"; label: string; retry: false; final: true }
  | { kind: "not_incorporated"; label: string; detail: string; retry: false; final: true }
  | { kind: "failed"; label: string; detail: string; retry: false; final: true }
  | { kind: "rejected"; label: string; detail: string; retry: false; final: true }
  /** Membership was lost: nothing was submitted and there is no receipt. */
  | { kind: "not_submitted"; label: string; detail: string; retry: false; final: true }
  | { kind: "in_progress"; label: string; detail: string; retry: true; final: false }
  | { kind: "pending_retry"; label: string; detail: string; retry: true; final: false }
  | { kind: "network"; label: string; detail: string; retry: true; final: false };

const text = (value: unknown): string => (typeof value === "string" ? value : "");

export function classifyIngest(attempt: IngestAttempt): IngestView {
  if (attempt.kind === "transport_error") {
    return {
      kind: "network",
      label: "Network error: outcome unknown",
      detail: `${attempt.message}. Retrying sends the same request and ids, so it cannot create a duplicate.`,
      retry: true,
      final: false,
    };
  }
  const body = attempt.body;
  switch (body.status) {
    case "incorporated":
      return { kind: "incorporated", label: "Incorporated", retry: false, final: true };
    case "not_incorporated": {
      const receipt = body["receipt"] as { outcome?: string; reason_code?: string } | undefined;
      const matches = Array.isArray(body["matches"]) ? body["matches"].length : 0;
      return {
        kind: "not_incorporated",
        label: "Not incorporated",
        detail:
          `The operation ended ${receipt?.outcome ?? "REJECTED"}` +
          (receipt?.reason_code ? ` (${receipt.reason_code})` : "") +
          `; nothing was added to the workspace.` +
          (matches > 0 ? ` ${String(matches)} matching source(s) you can read.` : ""),
        retry: false,
        final: true,
      };
    }
    case "failed": {
      const failure = body["failure"] as { code?: string; message?: string } | undefined;
      return {
        kind: "failed",
        label: "Fetch or parse failed before freezing",
        detail: `${failure?.code ?? "FAILED"}: ${failure?.message ?? "the input could not be read"}. Not retryable; change the input.`,
        retry: false,
        final: true,
      };
    }
    case "rejected":
      return {
        kind: "rejected",
        label: "Rejected before any fetch",
        detail: `${text(body["code"])}: ${text(body["message"])}`,
        retry: false,
        final: true,
      };
    case "not_submitted":
      return {
        kind: "not_submitted",
        label: "Not submitted: workspace membership was lost",
        detail:
          "Nothing was submitted and no receipt exists. The frozen input is kept; if you are re-added, the same request resubmits unchanged.",
        retry: false,
        final: true,
      };
    case "in_progress":
      return {
        kind: "in_progress",
        label: "In progress elsewhere",
        detail: "Another worker holds this request. Retry shortly; it is the same request.",
        retry: true,
        final: false,
      };
    case "pending_retry":
      return {
        kind: "pending_retry",
        label: "Pending retry: not yet incorporated",
        detail:
          "A transport, database or serialization failure interrupted submission. The frozen input is kept; retry sends the same request.",
        retry: true,
        final: false,
      };
    default:
      return {
        kind: "rejected",
        label: "Unexpected response",
        detail: `status ${text(body.status) || "unknown"} (HTTP ${String(attempt.http)})`,
        retry: false,
        final: true,
      };
  }
}

export function pasteFields(draft: IngestDraft, input: { text: string; filename?: string }) {
  return {
    ...draft,
    text: input.text,
    media_type: "text/plain",
    ...(input.filename ? { filename: input.filename } : {}),
  };
}

export function urlFields(draft: IngestDraft, url: string) {
  return { ...draft, url };
}
