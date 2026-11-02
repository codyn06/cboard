import type { OperationEnvelope, Receipt, TargetRef, Uuid } from "@cboard/contracts";
import type { EndState, InkPoint, PointerKind, TerminalState } from "../types.js";

/** One AppendStrokeChunk awaiting (or past) server acknowledgment. Bytes are immutable (INV-2). */
export interface OutboxEntry {
  stroke_id: string;
  index: number;
  chunk_id: string;
  digest: string;
  point_count: number;
  /** Null for chunks adopted from the server, which were never sent from here. */
  operation_id: string | null;
  idempotency_key: string | null;
  /** Exact serialized envelope; every retry sends these same bytes. */
  envelope_json: string | null;
  /**
   * Bumped when a stored envelope that the server answered with a terminal stale Board
   * precondition is re-derived under a new key. Absent means 0 (the original envelope).
   */
  generation?: number;
  /** Idempotency keys superseded by a re-derived envelope, kept for the audit trail. */
  superseded_keys?: string[];
  /** The first envelope bytes, kept verbatim once a replacement is derived (never rewritten). */
  original_envelope_json?: string;
  origin: "local" | "server";
  state: "pending" | "confirmed";
  /** Clock reading when the chunk and this entry became durable together. */
  durable_at: number;
}

/**
 * Durable intent to seal a stroke. It is written with the local seal and carries no envelope:
 * the SealStroke envelope is built later, with the server's then-current expected revision.
 */
export interface SealRecord {
  stroke_id: string;
  board_id: string;
  end_state: TerminalState;
  expected_chunk_count: number;
  last_chunk_digest: string;
  /** Bumped whenever a built envelope is discarded, so a rebuild gets a fresh key. */
  generation: number;
  operation_id: string | null;
  idempotency_key: string | null;
  envelope_json: string | null;
  state: "intent" | "built" | "confirmed";
}

export type QuarantineReason =
  | "chunk_diverged"
  | "digest_diverged"
  | "metadata_diverged"
  | "server_behind_confirmed"
  | "server_sealed_early"
  | "terminal_conflict"
  | "server_ahead_unadoptable"
  | "server_ahead_unverified"
  | "rejected"
  | "unresolved";

export interface QuarantineRecord {
  reason: QuarantineReason;
  detail: string;
  at: number;
  server: ServerSummary | null;
}

export interface ServerSummary {
  revision: number;
  end_state: EndState;
  chunk_count: number;
}

export interface SyncRecord {
  stroke_id: string;
  board_id: string;
  frame_id: string | null;
  /** Contiguous chunks the server has acknowledged or that were adopted from it. Never decreases. */
  confirmed_chunks: number;
  confirmed_points: number;
  status: "active" | "quarantined";
  quarantine: QuarantineRecord | null;
  /** The terminal state the server reported, kept beside (never over) the local end state. */
  server_end_state: EndState | null;
}

export interface EnvelopeDraft {
  operation_id: Uuid;
  idempotency_key: string;
  name: "AppendStrokeChunk" | "SealStroke";
  payload: unknown;
  targets: TargetRef[];
}

/** Fills in identity (workspace, actor, authz context); the journal decides everything else. */
export interface EnvelopeBuilder {
  build(draft: EnvelopeDraft): OperationEnvelope;
}

export interface ServerChunk {
  id: string;
  index: number;
  digest: string;
  points: InkPoint[];
}

export interface ServerStrokeView {
  revision: number;
  board_id: string;
  pointer_type: PointerKind;
  coordinate_space: string;
  end_state: EndState;
  chunks: { id: string; index: number; digest: string }[];
}

/** The network edge. `submit` throws on a transport failure; a Receipt is always a server answer. */
export interface InkServerPort {
  submit(body: string): Promise<Receipt>;
  stroke(strokeId: string): Promise<ServerStrokeView | null>;
  /** Full chunks with indexes in [from, to). */
  chunks(strokeId: string, from: number, to: number): Promise<ServerChunk[]>;
}

/** confirmed <= durable <= captured. `captured_points` is null when no capture was reported. */
export interface StrokeCounts {
  captured_points: number | null;
  durable_chunks: number;
  durable_points: number;
  confirmed_chunks: number;
  confirmed_points: number;
}

export class InvariantError extends Error {
  constructor(detail: string) {
    super(`ink count invariant violated: ${detail}`);
    this.name = "InvariantError";
  }
}

export class AdoptionError extends Error {
  constructor(detail: string) {
    super(`server chunks not adopted: ${detail}`);
    this.name = "AdoptionError";
  }
}

export function countViolations(c: StrokeCounts): string[] {
  const out: string[] = [];
  if (c.confirmed_chunks > c.durable_chunks) out.push("confirmed chunks exceed durable chunks");
  if (c.confirmed_points > c.durable_points) out.push("confirmed points exceed durable points");
  if (c.captured_points !== null && c.durable_points > c.captured_points) {
    out.push("durable points exceed captured points");
  }
  return out;
}

export interface LatencySummary {
  n: number;
  p50: number;
  p95: number;
  max: number;
}

export function summarizeLatency(samples: readonly number[]): LatencySummary {
  if (samples.length === 0) return { n: 0, p50: 0, p95: 0, max: 0 };
  const sorted = [...samples].sort((a, b) => a - b);
  const at = (q: number): number =>
    sorted[Math.min(sorted.length - 1, Math.floor(q * sorted.length))] ?? 0;
  return { n: sorted.length, p50: at(0.5), p95: at(0.95), max: sorted[sorted.length - 1] ?? 0 };
}
