import type { RecordKind } from "@cboard/contracts";

type Content = Record<string, unknown>;

interface Column {
  /** SQL column name. */
  name: string;
  /** Content key when it differs from the column name. */
  key?: string;
  /** jsonb columns are serialized explicitly; node-postgres would send arrays as SQL arrays. */
  json?: boolean;
}

/**
 * Storage layout for one record kind. Immutable kinds are one row per ID (revision 1);
 * revisioned kinds keep history in `table` and the current pointer in `heads`.
 * `flatten`/`unflatten` map nested canonical shapes onto typed reference columns so the
 * database can enforce cross-kind foreign keys (Q5).
 */
export interface KindSpec {
  table: string;
  heads: string | null;
  columns: Column[];
  flatten?(content: Content): Content;
  unflatten?(row: Content): Content;
}

const col = (name: string, key?: string): Column => (key ? { name, key } : { name });
const json = (name: string, key?: string): Column =>
  key ? { name, key, json: true } : { name, json: true };

const REVIEW_TARGET_COLUMNS: Record<string, string> = {
  EvidenceRelationship: "target_relationship_id",
  Finding: "target_finding_id",
  Decision: "target_decision_id",
};

const CARD_VIEW_COLUMNS: Record<string, string> = {
  Source: "view_source_id",
  SourceSnapshot: "view_snapshot_id",
  Excerpt: "view_excerpt_id",
  Claim: "view_claim_id",
  EvidenceRelationship: "view_relationship_id",
  Finding: "view_finding_id",
  Decision: "view_decision_id",
};

function withoutKeys(content: Content, keys: string[]): Content {
  const out = { ...content };
  for (const key of keys) Reflect.deleteProperty(out, key);
  return out;
}

export const KINDS: Record<RecordKind, KindSpec | null> = {
  Source: {
    table: "sources",
    heads: "source_heads",
    columns: [
      json("locator"),
      json("identifiers"),
      col("rights"),
      col("retention_notes"),
      col("latest_snapshot_id"),
    ],
  },
  SourceSnapshot: {
    table: "source_snapshots",
    heads: null,
    columns: [
      col("source_id"),
      col("retrieved_at"),
      col("content_hash"),
      col("parser_version"),
      col("rights"),
      col("retention_notes"),
      col("media_type"),
      col("text"),
    ],
    flatten(c) {
      const body = c["content"] as { media_type: string; text: string };
      return { ...withoutKeys(c, ["content"]), media_type: body.media_type, text: body.text };
    },
    unflatten(r) {
      return {
        ...withoutKeys(r, ["media_type", "text"]),
        content: { media_type: r["media_type"], text: r["text"] },
      };
    },
  },
  Excerpt: {
    table: "excerpts",
    heads: null,
    columns: [
      col("snapshot_id"),
      col("exact_quote"),
      col("prefix"),
      col("suffix"),
      col("page"),
      json("region"),
      col("start_offset"),
      col("end_offset"),
      col("anchor_state"),
    ],
  },
  Claim: { table: "claims", heads: "claim_heads", columns: [col("current_revision")] },
  ClaimRevision: {
    table: "claim_revisions",
    heads: null,
    columns: [
      col("claim_id"),
      // The claim's revision number; immutable rows have no metadata revision column.
      col("revision"),
      col("text"),
      col("scope"),
      col("author"),
      col("supersedes_revision"),
    ],
  },
  EvidenceRelationship: {
    table: "evidence_relationships",
    heads: "evidence_relationship_heads",
    columns: [
      col("evidence_kind"),
      col("evidence_id"),
      col("claim_id"),
      col("claim_revision"),
      col("type"),
      col("scope"),
      col("explanation"),
      json("extraction_method"),
      col("review_status"),
      col("assessment_state"),
      col("review_ids"),
    ],
    flatten(c) {
      const evidence = c["evidence_ref"] as { kind: string; id: string };
      const claim = c["claim_ref"] as { id: string; revision: number };
      return {
        ...withoutKeys(c, ["evidence_ref", "claim_ref"]),
        evidence_kind: evidence.kind,
        evidence_id: evidence.id,
        claim_id: claim.id,
        claim_revision: claim.revision,
      };
    },
    unflatten(r) {
      return {
        ...withoutKeys(r, ["evidence_kind", "evidence_id", "claim_id", "claim_revision"]),
        evidence_ref: { kind: r["evidence_kind"], id: r["evidence_id"] },
        claim_ref: { id: r["claim_id"], revision: r["claim_revision"] },
      };
    },
  },
  Finding: {
    table: "findings",
    heads: "finding_heads",
    columns: [
      col("statement"),
      col("scope"),
      json("evidence_relationship_refs"),
      json("assumptions"),
      json("limitations"),
      col("owner_id"),
      col("review_status"),
      col("review_ids"),
    ],
  },
  Decision: {
    table: "decisions",
    heads: "decision_heads",
    columns: [
      col("question"),
      json("options"),
      json("criteria"),
      json("evidence_refs"),
      json("assumptions"),
      col("owner_id"),
      col("chosen_option"),
      json("pinned_versions"),
      json("revisit_conditions"),
      col("review_status"),
      col("review_ids"),
    ],
  },
  Job: {
    table: "jobs",
    heads: "job_heads",
    columns: [
      col("question"),
      json("scope"),
      json("budget"),
      col("deadline"),
      json("subquestions"),
      col("stopping_rule"),
      col("context_policy"),
      col("status"),
      // GRANT is an SQL keyword.
      json("grant_", "grant"),
      json("lease"),
    ],
  },
  Proposal: {
    table: "proposals",
    heads: "proposal_heads",
    columns: [
      json("generated_by"),
      col("job_id"),
      json("operations"),
      json("dependencies"),
      json("relied_targets"),
      col("patch_revision"),
      col("patch_digest"),
      col("supersedes_proposal_id"),
      col("state"),
      col("reason_codes"),
      json("validation_report"),
      col("applied_operation_ids"),
      col("reject_reason"),
    ],
  },
  Approval: {
    table: "approvals",
    heads: null,
    columns: [
      col("proposal_id"),
      col("patch_revision"),
      col("patch_digest"),
      col("selected_operation_ids"),
      json("target_revisions"),
      col("authorized_by"),
      col("authorized_at"),
    ],
  },
  AutoPolicy: {
    table: "auto_policies",
    heads: "auto_policy_heads",
    columns: [
      col("granted_by"),
      json("scope"),
      col("allowed_operations"),
      col("protected"),
      json("limits"),
      col("expires_at"),
      col("revoked_at"),
    ],
  },
  Review: {
    table: "reviews",
    heads: null,
    columns: [
      col("target_kind"),
      col("target_relationship_id"),
      col("target_finding_id"),
      col("target_decision_id"),
      col("target_revision"),
      col("reviewer_id"),
      col("reviewed_at"),
      col("judgment"),
      col("comment"),
    ],
    flatten(c) {
      const target = c["target"] as { kind: string; id: string; revision: number };
      const column = REVIEW_TARGET_COLUMNS[target.kind];
      if (!column) throw new Error(`review target kind ${target.kind} has no column`);
      return {
        ...withoutKeys(c, ["target"]),
        target_kind: target.kind,
        [column]: target.id,
        target_revision: target.revision,
      };
    },
    unflatten(r) {
      const kind = r["target_kind"] as string;
      const column = REVIEW_TARGET_COLUMNS[kind] ?? "";
      return {
        ...withoutKeys(r, [
          "target_kind",
          "target_revision",
          ...Object.values(REVIEW_TARGET_COLUMNS),
        ]),
        target: { kind, id: r[column], revision: r["target_revision"] },
      };
    },
  },
  Board: {
    table: "boards",
    heads: "board_heads",
    columns: [col("title"), col("owner_id"), col("default_mode")],
  },
  Frame: {
    table: "frames",
    heads: "frame_heads",
    columns: [
      col("board_id"),
      col("title"),
      json("bounds"),
      col("mode"),
      col("locked"),
      json("auto_policy_ref"),
    ],
  },
  Stroke: {
    table: "strokes",
    heads: "stroke_heads",
    columns: [
      col("board_id"),
      col("frame_id"),
      col("pointer_type"),
      col("coordinate_space"),
      col("chunk_refs"),
      col("end_state"),
      col("pressure_reported"),
    ],
  },
  Card: {
    table: "cards",
    heads: "card_heads",
    columns: [
      col("board_id"),
      col("frame_id"),
      col("view_kind"),
      col("view_mode"),
      col("view_revision"),
      ...Object.values(CARD_VIEW_COLUMNS).map((name) => col(name)),
      json("position"),
      json("size"),
      col("locked"),
    ],
    flatten(c) {
      const view = c["view_of"] as { kind: string; id: string; mode: string; revision?: number };
      const column = CARD_VIEW_COLUMNS[view.kind];
      if (!column) throw new Error(`card view kind ${view.kind} has no column`);
      return {
        ...withoutKeys(c, ["view_of"]),
        view_kind: view.kind,
        view_mode: view.mode,
        view_revision: view.revision ?? null,
        [column]: view.id,
      };
    },
    unflatten(r) {
      const kind = r["view_kind"] as string;
      const revision = r["view_revision"] as number | null;
      return {
        ...withoutKeys(r, [
          "view_kind",
          "view_mode",
          "view_revision",
          ...Object.values(CARD_VIEW_COLUMNS),
        ]),
        view_of: {
          kind,
          id: r[CARD_VIEW_COLUMNS[kind] ?? ""],
          mode: r["view_mode"],
          ...(revision === null ? {} : { revision }),
        },
      };
    },
  },
  // Operation and Commit have their own tables (operations, commits), not record rows.
  Operation: null,
  Commit: null,
};

export function specOf(kind: RecordKind): KindSpec {
  const spec = KINDS[kind];
  if (!spec) throw new Error(`${kind} is not stored as a record`);
  return spec;
}

/** Content object -> ordered SQL parameter values for `spec.columns`. */
export function toParams(spec: KindSpec, content: Content): unknown[] {
  const flat = spec.flatten ? spec.flatten(content) : content;
  // A canonical field without a column would be silently lost; refuse instead.
  const known = new Set(spec.columns.map((c) => c.key ?? c.name));
  const unknown = Object.keys(flat).filter((k) => !known.has(k));
  if (unknown.length > 0) {
    throw new Error(`${spec.table} has no column for ${unknown.join(", ")}`);
  }
  return spec.columns.map((c) => {
    const value = flat[c.key ?? c.name] ?? null;
    return c.json && value !== null ? JSON.stringify(value) : value;
  });
}

/** SQL row -> content object; server instants come back as ISO strings. */
export function fromRow(spec: KindSpec, row: Content): Content {
  const flat: Content = {};
  for (const c of spec.columns) {
    const value = row[c.name];
    flat[c.key ?? c.name] = value instanceof Date ? value.toISOString() : (value ?? null);
  }
  return spec.unflatten ? spec.unflatten(flat) : flat;
}
