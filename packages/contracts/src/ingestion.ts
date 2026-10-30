import type { Uuid } from "./ids.js";
import type { IdentityField } from "./identity.js";

/** Offsets are UTF-16 code units, half-open [start, end), into the snapshot text. */
export interface Span {
  start: number;
  end: number;
}

export type SnapshotBlock = (
  | { type: "heading"; level: 1 | 2 | 3 | 4 | 5 | 6 }
  | { type: "paragraph" }
  | { type: "table"; rows: { cells: ({ header: boolean } & Span)[] }[] }
) &
  Span;

export interface SnapshotStructure {
  version: 1;
  blocks: SnapshotBlock[];
}

export interface ParseIssue {
  code: "table_header_uncertain" | "encoding_guessed" | "active_content_dropped";
  block_index: number | null;
  span: Span | null;
}

export interface IngestFingerprintInput {
  workspace_id: Uuid;
  principal_id: Uuid;
  mode: "url" | "doi" | "text" | "upload";
  value: string | null;
  body_sha256: string | null;
  filename: string | null;
  media_type: string | null;
  operation_id: Uuid;
  source_id: Uuid;
  snapshot_id: Uuid;
  expected_source_revision: number | null;
}

export type IngestFailureCode =
  | "FETCH_BLOCKED"
  | "FETCH_TIMEOUT"
  | "FETCH_TOO_LARGE"
  | "FETCH_STATUS"
  | "UNSUPPORTED_MEDIA"
  | "PARSE_FAILED";

export type IngestionState = "claimed" | "frozen" | "committed" | "failed";

/**
 * A problem migration 003 found deriving source identities from HEAD revisions. Defined in
 * contracts (not postgres) because the SQL DETAIL JSON, the preflight CLI and tests share it.
 * Issue order: workspace_id, kind, scheme, normalized (ambiguous) or raw (invalid), field
 * (invalid only), first claimant source_id, all compared by code point.
 */
export interface Mig003Claimant {
  source_id: Uuid;
  /** HEAD revision the candidate was read from. */
  revision: number;
  field: IdentityField;
  raw: string;
}

export type Mig003Issue =
  | {
      kind: "ambiguous";
      workspace_id: Uuid;
      scheme: "doi" | "arxiv" | "url";
      normalized: string;
      /** Every candidate row naming this identity, sorted by source_id, field, raw. */
      claimants: Mig003Claimant[];
    }
  | {
      kind: "invalid";
      workspace_id: Uuid;
      scheme: "doi" | "arxiv" | "url";
      /** Provenance: a recorded identifier field, the locator, or an identifier extracted from a doi.org / arxiv.org locator. */
      field: IdentityField;
      raw: string;
      source_id: Uuid;
    };

export interface Mig003Report {
  issue_count: number;
  /** First 100 issues in the documented order. */
  issues: Mig003Issue[];
  truncated: boolean;
}
