import type { ReviewJudgment, Uuid } from "@cboard/contracts";
import { sha256 } from "../canonical.js";
import { conflict, reject } from "../errors.js";
import { Obj } from "../payload.js";
import type { OpCtx, OpDef } from "../types.js";

const EXTRACTION_TAGS = ["manual", "rule", "model", "imported"] as const;
const EVIDENCE_TYPES = ["supports", "challenges", "qualifies", "contextualizes"] as const;
const JUDGMENTS = ["reviewed", "rejected", "changes_requested"] as const;

/**
 * Anchors a quote in snapshot text (SRC/EV excerpt rules). Returns offsets only
 * for exactly one occurrence of prefix+quote+suffix; zero or several matches
 * return null and are never resolved to a "nearest" candidate.
 */
export function matchQuote(
  text: string,
  quote: string,
  prefix: string | null,
  suffix: string | null,
): { start: number; end: number } | null {
  const lead = prefix ?? "";
  const needle = `${lead}${quote}${suffix ?? ""}`;
  let found = -1;
  for (let from = text.indexOf(needle); from !== -1; from = text.indexOf(needle, from + 1)) {
    if (found !== -1) return null;
    found = from;
  }
  if (found === -1) return null;
  const start = found + lead.length;
  return { start, end: start + quote.length };
}

function readIdentifiers(o: Obj): { doi: string | null; arxiv: string | null } {
  const identifiers = o.obj("identifiers");
  const parsed = { doi: identifiers.optStr("doi"), arxiv: identifiers.optStr("arxiv") };
  identifiers.done();
  return parsed;
}

export const addSource: OpDef = {
  action: "apply",
  isolation: "READ COMMITTED",
  effect: "active_graph",
  prepare(raw) {
    const o = new Obj(raw, "payload");
    const sourceId = o.uuid("source_id");
    const snapshotId = o.uuid("snapshot_id");
    const existing = o.has("expected_source_revision")
      ? o.int("expected_source_revision", 1)
      : null;
    const source = o.obj("source");
    const locator = source.obj("locator");
    const meta = {
      locator: {
        kind: locator.oneOf("kind", ["url", "file", "text"] as const),
        value: locator.str("value"),
      },
      identifiers: readIdentifiers(source),
      rights: source.str("rights"),
      retention_notes: source.optStr("retention_notes"),
    };
    locator.done();
    source.done();
    const snap = o.obj("snapshot");
    const snapshot = {
      retrieved_at: snap.str("retrieved_at"),
      parser_version: snap.str("parser_version"),
      rights: snap.str("rights"),
      retention_notes: snap.optStr("retention_notes"),
      media_type: snap.str("media_type"),
      text: snap.str("text"),
      content_hash: snap.optStr("content_hash"),
    };
    snap.done();
    o.done();
    return {
      writes: [
        { kind: "SourceSnapshot", id: snapshotId, mode: "create" },
        { kind: "Source", id: sourceId, mode: existing === null ? "create" : "update" },
      ],
      resourceId: sourceId,
      async run(ctx) {
        const hash = sha256(snapshot.text);
        if (snapshot.content_hash !== null && snapshot.content_hash !== hash) {
          throw reject("PAYLOAD_INVALID", "snapshot.content_hash does not match the supplied text");
        }
        await ctx.create("SourceSnapshot", snapshotId, {
          source_id: sourceId,
          retrieved_at: snapshot.retrieved_at,
          content_hash: hash,
          parser_version: snapshot.parser_version,
          rights: snapshot.rights,
          retention_notes: snapshot.retention_notes,
          content: { media_type: snapshot.media_type, text: snapshot.text },
        });
        if (existing === null) {
          await ctx.create("Source", sourceId, { ...meta, latest_snapshot_id: snapshotId });
        } else {
          const head = await ctx.require("Source", sourceId);
          await ctx.revise("Source", sourceId, existing, {
            ...head.content,
            latest_snapshot_id: snapshotId,
          });
        }
        return undefined;
      },
    };
  },
};

export const createExcerpt: OpDef = {
  action: "apply",
  isolation: "READ COMMITTED",
  effect: "active_graph",
  prepare(raw) {
    const o = new Obj(raw, "payload");
    const excerptId = o.uuid("excerpt_id");
    const snapshotId = o.uuid("snapshot_id");
    const quote = o.str("exact_quote");
    const prefix = o.optStr("prefix");
    const suffix = o.optStr("suffix");
    const page = o.has("page") ? o.int("page", 1) : null;
    let region: Record<string, unknown> | null = null;
    if (o.has("region")) {
      const r = o.obj("region");
      region = {
        x: r.num("x"),
        y: r.num("y"),
        width: r.num("width"),
        height: r.num("height"),
        units: r.str("units"),
      };
      r.done();
    }
    o.done();
    return {
      writes: [{ kind: "Excerpt", id: excerptId, mode: "create" }],
      resourceId: excerptId,
      async run(ctx) {
        const snapshot = await ctx.require("SourceSnapshot", snapshotId);
        const content = snapshot.content["content"] as { text: string };
        const match = matchQuote(content.text, quote, prefix, suffix);
        await ctx.create("Excerpt", excerptId, {
          snapshot_id: snapshotId,
          exact_quote: quote,
          prefix,
          suffix,
          page,
          region,
          start_offset: match?.start ?? null,
          end_offset: match?.end ?? null,
          anchor_state: match ? "resolved" : "unresolved",
        });
        return undefined;
      },
    };
  },
};

export const createClaim: OpDef = {
  action: "apply",
  isolation: "READ COMMITTED",
  effect: "active_graph",
  prepare(raw) {
    const o = new Obj(raw, "payload");
    const claimId = o.uuid("claim_id");
    const revisionId = o.uuid("claim_revision_id");
    const text = o.str("text");
    const scope = o.str("scope");
    o.done();
    return {
      writes: [
        { kind: "Claim", id: claimId, mode: "create" },
        { kind: "ClaimRevision", id: revisionId, mode: "create" },
      ],
      resourceId: claimId,
      async run(ctx) {
        await ctx.create("ClaimRevision", revisionId, {
          claim_id: claimId,
          revision: 1,
          text,
          scope,
          author: ctx.env.actor.id,
          supersedes_revision: null,
        });
        await ctx.create("Claim", claimId, { current_revision: 1 });
        return undefined;
      },
    };
  },
};

export const reviseClaim: OpDef = {
  action: "apply",
  isolation: "SERIALIZABLE",
  effect: "active_graph",
  prepare(raw) {
    const o = new Obj(raw, "payload");
    const claimId = o.uuid("claim_id");
    const revisionId = o.uuid("claim_revision_id");
    const text = o.str("text");
    const scope = o.str("scope");
    o.done();
    return {
      writes: [
        { kind: "Claim", id: claimId, mode: "update" },
        { kind: "ClaimRevision", id: revisionId, mode: "create" },
      ],
      resourceId: claimId,
      async run(ctx) {
        const claim = await ctx.require("Claim", claimId);
        const n = claim.content["current_revision"] as number;
        await ctx.create("ClaimRevision", revisionId, {
          claim_id: claimId,
          revision: n + 1,
          text,
          scope,
          author: ctx.env.actor.id,
          supersedes_revision: n,
        });
        await ctx.revise("Claim", claimId, claim.revision, { current_revision: n + 1 });
        // INV-27 / T6: relationships on the old revision are flagged for reassessment by the
        // system; review_status stays human-written and untouched (INV-18).
        const stale = await ctx.tx.relationshipsOnClaimRevision(ctx.env.workspace_id, claimId, n);
        for (const rel of stale) {
          await ctx.revise("EvidenceRelationship", rel.id, rel.revision, {
            ...rel.content,
            assessment_state: "needs_reassessment",
          });
        }
        return undefined;
      },
    };
  },
};

export const createEvidenceRelationship: OpDef = {
  action: "apply",
  isolation: "SERIALIZABLE",
  effect: "active_graph",
  prepare(raw) {
    const o = new Obj(raw, "payload");
    const relationshipId = o.uuid("relationship_id");
    const evidence = o.obj("evidence_ref");
    const evidenceKind = evidence.str("kind");
    const excerptId = evidence.uuid("id");
    evidence.done();
    const claimRef = o.obj("claim_ref");
    const claimId = claimRef.uuid("id");
    const claimRevision = claimRef.int("revision", 1);
    claimRef.done();
    const type = o.oneOf("type", EVIDENCE_TYPES);
    const scope = o.optStr("scope");
    const explanation = o.str("explanation");
    const method = o.obj("extraction_method");
    const extraction = {
      tag: method.oneOf("tag", EXTRACTION_TAGS),
      identifier: method.optStr("identifier"),
    };
    method.done();
    o.done();
    return {
      writes: [
        { kind: "EvidenceRelationship", id: relationshipId, mode: "create" },
        { kind: "Claim", id: claimId, mode: "rely" },
      ],
      resourceId: relationshipId,
      async run(ctx) {
        // Phase 0 resolves only Excerpt evidence; TableCell/ResultReference are reserved (INV-4).
        if (evidenceKind !== "Excerpt") {
          throw reject("UNSUPPORTED_REF", `evidence_ref kind ${evidenceKind} is not supported`);
        }
        if ((extraction.tag === "rule" || extraction.tag === "model") && !extraction.identifier) {
          throw reject("PAYLOAD_INVALID", "rule/model extraction requires an identifier");
        }
        const excerpt = await ctx.require("Excerpt", excerptId);
        if (excerpt.content["anchor_state"] !== "resolved") {
          throw reject(
            "STRUCTURAL_VIOLATION",
            "an unresolved excerpt cannot support a relationship",
          );
        }
        const claim = await ctx.require("Claim", claimId);
        if (claim.content["current_revision"] !== claimRevision) {
          throw conflict("STALE_PRECONDITION", [
            { kind: "Claim", id: claimId, revision: claim.revision },
          ]);
        }
        await ctx.create("EvidenceRelationship", relationshipId, {
          evidence_ref: { kind: "Excerpt", id: excerptId },
          claim_ref: { id: claimId, revision: claimRevision },
          type,
          scope,
          explanation,
          extraction_method: extraction,
          review_status: "unreviewed",
          assessment_state: "current",
          review_ids: [],
        });
        return undefined;
      },
    };
  },
};

export const recordReview: OpDef = {
  action: "review",
  isolation: "SERIALIZABLE",
  effect: "active_graph",
  prepare(raw) {
    const o = new Obj(raw, "payload");
    const reviewId = o.uuid("review_id");
    const target = o.obj("target");
    const targetRef = {
      kind: target.oneOf("kind", ["EvidenceRelationship", "Finding", "Decision"] as const),
      id: target.uuid("id"),
      revision: target.int("revision", 1),
    };
    target.done();
    const judgment: ReviewJudgment = o.oneOf("judgment", JUDGMENTS);
    const comment = o.optStr("comment");
    o.done();
    return {
      writes: [
        { kind: "Review", id: reviewId, mode: "create" },
        { kind: targetRef.kind, id: targetRef.id, mode: "update" },
      ],
      resourceId: targetRef.id,
      async run(ctx: OpCtx) {
        if (ctx.env.actor.kind !== "human") {
          throw reject("AUTHORIZATION_DENIED", "only a human principal records a review (INV-18)");
        }
        const row = await ctx.require(targetRef.kind, targetRef.id);
        if (row.revision !== targetRef.revision) {
          throw conflict("STALE_PRECONDITION", [
            { kind: targetRef.kind, id: targetRef.id, revision: row.revision },
          ]);
        }
        if (targetRef.kind === "Finding") {
          const refs = row.content["evidence_relationship_refs"];
          if (!Array.isArray(refs) || refs.length === 0) {
            throw reject(
              "STRUCTURAL_VIOLATION",
              "a Finding needs an evidence relationship (EV-10)",
            );
          }
        }
        await ctx.create("Review", reviewId, {
          target: targetRef,
          reviewer_id: ctx.env.actor.id,
          reviewed_at: ctx.now,
          judgment,
          comment,
        });
        const reviewIds = (row.content["review_ids"] as Uuid[] | undefined) ?? [];
        await ctx.revise(targetRef.kind, targetRef.id, row.revision, {
          ...row.content,
          review_status: judgment,
          review_ids: [...reviewIds, reviewId],
        });
        return undefined;
      },
    };
  },
};

/**
 * AssessRelationship (INV-27, INV-18, T14): a human states they assessed a flagged relationship
 * against a specific claim revision. It is not a Review and never touches review_status or
 * review_ids. The relationship head and claim head are rechecked here, inside the applying
 * transaction (AI-17).
 */
export const assessRelationship: OpDef = {
  action: "review",
  isolation: "SERIALIZABLE",
  effect: "active_graph",
  prepare(raw) {
    const o = new Obj(raw, "payload");
    const relationshipId = o.uuid("relationship_id");
    const ref = o.obj("assessed_claim_ref");
    const claimId = ref.uuid("id");
    const assessedRevision = ref.int("revision", 1);
    ref.done();
    o.optStr("comment"); // validated; the contract keeps it in the request digest only
    o.done();
    return {
      writes: [
        { kind: "EvidenceRelationship", id: relationshipId, mode: "update" },
        { kind: "Claim", id: claimId, mode: "rely" },
      ],
      resourceId: relationshipId,
      async run(ctx: OpCtx) {
        if (ctx.env.actor.kind !== "human") {
          throw reject("AUTHORIZATION_DENIED", "only a human principal assesses (INV-18, T14)");
        }
        // require() enforces each target's expected revision (CONFLICTED STALE_PRECONDITION).
        const rel = await ctx.require("EvidenceRelationship", relationshipId);
        const claim = await ctx.require("Claim", claimId);
        const claimRef = rel.content["claim_ref"] as { id: Uuid; revision: number };
        if (claimRef.id !== claimId) {
          throw reject("STRUCTURAL_VIOLATION", "the claim target is not the relationship's claim");
        }
        if (rel.content["assessment_state"] !== "needs_reassessment") {
          throw reject("STRUCTURAL_VIOLATION", "the relationship is not awaiting reassessment");
        }
        const head = claim.content["current_revision"] as number;
        if (assessedRevision > head) {
          throw reject("STRUCTURAL_VIOLATION", "the assessed claim revision does not exist");
        }
        if (assessedRevision < head && assessedRevision <= claimRef.revision) {
          throw reject(
            "STRUCTURAL_VIOLATION",
            "the assessed claim revision is not newer than the one already assessed",
          );
        }
        if (assessedRevision < head) {
          // Historical (INV-27): append a relationship revision that binds claim_ref to the
          // assessed revision and keeps needs_reassessment. The assessor and time are the
          // revision's created_by/created_at; review_status and review_ids are untouched.
          const recorded = await ctx.revise("EvidenceRelationship", relationshipId, rel.revision, {
            ...rel.content,
            claim_ref: { id: claimId, revision: assessedRevision },
          });
          return {
            assessment: {
              kind: "assessed_historical",
              relationship_id: relationshipId,
              relationship_revision: recorded,
              assessed_claim_revision: assessedRevision,
              claim_head_revision: head,
            },
          };
        }
        const next = await ctx.revise("EvidenceRelationship", relationshipId, rel.revision, {
          ...rel.content,
          claim_ref: { id: claimId, revision: assessedRevision },
          assessment_state: "current",
        });
        return {
          assessment: {
            kind: "assessed_current",
            relationship_id: relationshipId,
            relationship_revision: next,
            assessed_claim_revision: assessedRevision,
          },
        };
      },
    };
  },
};
