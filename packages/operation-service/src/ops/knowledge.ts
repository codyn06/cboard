import {
  analyzeLocatorUrl,
  normalizeIdentity,
  type ParseIssue,
  type ReviewJudgment,
  type SnapshotBlock,
  type SnapshotStructure,
  type SourceMatch,
  type Uuid,
} from "@cboard/contracts";
import type { Tx } from "@cboard/postgres";
import { createHash } from "node:crypto";
import { sha256 } from "../canonical.js";
import { OpFailure, conflict, reject } from "../errors.js";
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

const SHA256_HEX = /^[0-9a-f]{64}$/;
const URL_USERINFO = /^[a-z][a-z0-9+.-]*:\/\/[^/?#]*@/i;
const PARSE_ISSUE_CODES = [
  "table_header_uncertain",
  "encoding_guessed",
  "active_content_dropped",
] as const;

function noCredentials(value: string | null, where: string): void {
  if (value !== null && URL_USERINFO.test(value.trim())) {
    throw reject("PAYLOAD_INVALID", `${where} must not contain URL credentials`);
  }
}

function readSpan(o: Obj, limit: number, where: string): { start: number; end: number } {
  const span = { start: o.int("start"), end: o.int("end") };
  if (span.end < span.start || span.end > limit) {
    throw reject("PAYLOAD_INVALID", `${where} span is outside the snapshot text`);
  }
  return span;
}

/** Structure offsets are UTF-16 units into the snapshot text (contracts/ingestion.ts). */
function readStructure(raw: unknown, textLength: number): SnapshotStructure {
  const o = new Obj(raw, "payload.snapshot.structure");
  if (o.int("version") !== 1) throw reject("PAYLOAD_INVALID", "structure.version must be 1");
  const blocks = o.arr("blocks").map((entry, i): SnapshotBlock => {
    const where = `payload.snapshot.structure.blocks[${String(i)}]`;
    const b = new Obj(entry, where);
    const type = b.oneOf("type", ["heading", "paragraph", "table"] as const);
    const span = readSpan(b, textLength, where);
    let block: SnapshotBlock;
    if (type === "heading") {
      const level = b.int("level", 1);
      if (level > 6) throw reject("PAYLOAD_INVALID", `${where}.level must be 1..6`);
      block = { type, level: level as 1 | 2 | 3 | 4 | 5 | 6, ...span };
    } else if (type === "paragraph") {
      block = { type, ...span };
    } else {
      const rows = b.arr("rows").map((rowRaw, r) => {
        const row = new Obj(rowRaw, `${where}.rows[${String(r)}]`);
        const cells = row.arr("cells").map((cellRaw, c) => {
          const cell = new Obj(cellRaw, `${where}.rows[${String(r)}].cells[${String(c)}]`);
          const parsed = { header: cell.bool("header"), ...readSpan(cell, textLength, where) };
          cell.done();
          return parsed;
        });
        row.done();
        return { cells };
      });
      block = { type, rows, ...span };
    }
    b.done();
    return block;
  });
  o.done();
  return { version: 1, blocks };
}

function readParseIssues(raw: unknown[], textLength: number, blocks: number): ParseIssue[] {
  return raw.map((entry, i) => {
    const where = `payload.snapshot.parse_issues[${String(i)}]`;
    const o = new Obj(entry, where);
    const code = o.oneOf("code", PARSE_ISSUE_CODES);
    const blockIndex = o.optInt("block_index");
    if (blockIndex !== null && blockIndex >= blocks) {
      throw reject("PAYLOAD_INVALID", `${where}.block_index is outside the structure`);
    }
    let span: { start: number; end: number } | null = null;
    if (o.has("span")) {
      const s = o.obj("span");
      span = readSpan(s, textLength, where);
      s.done();
    }
    o.done();
    return { code, block_index: blockIndex, span };
  });
}

type Identity = { scheme: "doi" | "arxiv" | "url"; value: string };

/** Canonical identities of a source; an unsupported value is a payload error, never skipped. */
function identitiesOf(
  locator: { kind: string; value: string },
  identifiers: { doi: string | null; arxiv: string | null },
): Identity[] {
  const found = new Map<string, Identity>();
  const add = (scheme: Identity["scheme"], raw: string | null, what: string): void => {
    if (raw === null) return;
    const value = normalizeIdentity(scheme, raw);
    if (value === null) throw reject("PAYLOAD_INVALID", `${what} is not a supported identifier`);
    found.set(`${scheme}:${value}`, { scheme, value });
  };
  if (locator.kind === "url") {
    const analysis = analyzeLocatorUrl(locator.value);
    if (analysis.invalid.length > 0) {
      throw reject("PAYLOAD_INVALID", "source locator is not a supported http(s) URL");
    }
    for (const v of analysis.valid) found.set(`${v.scheme}:${v.value}`, v);
  }
  add("doi", identifiers.doi, "identifiers.doi");
  add("arxiv", identifiers.arxiv, "identifiers.arxiv");
  return [...found.values()];
}

interface Matches {
  /** Existing sources that own at least one offered identity, with the identities they own. */
  bySource: Map<Uuid, { matched: Set<Identity["scheme"]>; owned: Set<string> }>;
}

async function findMatches(tx: Tx, workspace: Uuid, identities: Identity[]): Promise<Matches> {
  const bySource: Matches["bySource"] = new Map();
  for (const row of await tx.findSourceIdentities(workspace, identities)) {
    let e = bySource.get(row.source_id);
    if (!e) {
      e = { matched: new Set(), owned: new Set() };
      bySource.set(row.source_id, e);
    }
    e.matched.add(row.scheme);
    e.owned.add(`${row.scheme}:${row.value}`);
  }
  return { bySource };
}

async function toSourceMatches(
  tx: Tx,
  workspace: Uuid,
  matches: Matches,
  skip: Uuid,
): Promise<SourceMatch[]> {
  const out: SourceMatch[] = [];
  const order: Identity["scheme"][] = ["doi", "arxiv", "url"];
  for (const [id, e] of [...matches.bySource].sort(([a], [b]) => (a < b ? -1 : 1))) {
    if (id === skip) continue;
    out.push({
      source_id: id,
      revision: (await tx.sourceHeadRevision(workspace, id)) ?? 1,
      matched: order.filter((k) => e.matched.has(k)),
      identical_snapshot_id: null,
    });
  }
  return out;
}

function duplicateOf(match: SourceMatch): OpFailure {
  const failure = {
    outcome: "CONFLICTED" as const,
    reason_code: "DUPLICATE_SOURCE" as const,
    current_revisions: [{ kind: "Source" as const, id: match.source_id, revision: match.revision }],
    duplicate: match,
  };
  return new OpFailure(failure);
}

function identityConflictOf(matches: SourceMatch[]): OpFailure {
  const failure = {
    outcome: "REJECTED" as const,
    reason_code: "IDENTITY_CONFLICT" as const,
    explanation: "the offered identifiers belong to more than one existing source",
    identity_conflicts: matches,
  };
  return new OpFailure(failure);
}

/**
 * SRC-05 / T4: canonical identity ownership, enforced for every AddSource path. A new source
 * whose identifiers are owned by one existing source is CONFLICTED DUPLICATE_SOURCE; owned by
 * several, or by another source while adding a snapshot to this one, is a rejected
 * IDENTITY_CONFLICT. Unowned identities are claimed in this transaction; the source_identities
 * primary key serializes concurrent claimants, and the loser re-evaluates against the
 * committed owner and fails with the typed result (never a raw constraint error).
 * Identical content is deliberately not an identity: no content-hash decision is made here
 * (research:173 reuses the snapshot, SRC-05 reuses the source; unresolved, INV-28).
 */
async function claimIdentities(
  tx: Tx,
  workspace: Uuid,
  sourceId: Uuid,
  isNew: boolean,
  identities: Identity[],
  operationId: Uuid,
): Promise<void> {
  for (let attempt = 0; attempt < 3; attempt++) {
    const matches = await findMatches(tx, workspace, identities);
    const others = await toSourceMatches(tx, workspace, matches, sourceId);
    const [only, ...rest] = others;
    if (only && isNew && rest.length === 0) throw duplicateOf(only);
    if (only) throw identityConflictOf(others);
    const owned = matches.bySource.get(sourceId)?.owned ?? new Set<string>();
    const missing = identities.filter((i) => !owned.has(`${i.scheme}:${i.value}`));
    if (missing.length === 0) return;
    const inserted = await tx.insertSourceIdentities(workspace, missing, sourceId, operationId);
    if (inserted === missing.length) return;
    // A concurrent claimant committed between the check and the insert: re-evaluate.
  }
  throw conflict("STALE_PRECONDITION", []);
}

/**
 * Snapshot fields that attest where the bytes came from and how they were parsed. Only the
 * server-side ingestion path, after it has fetched and parsed, may set them (INV-30: a
 * caller-computed raw_sha256 proves bytes, never retrieval origin).
 */
const ATTESTED_SNAPSHOT_FIELDS = ["locator", "structure", "parse_issues", "raw_sha256"] as const;

/**
 * AddSource. The public definition rejects server-attested snapshot fields for every principal
 * (human, agent, Auto/proposal child); the attested definition is reachable only through
 * OperationService.submitIngestedAsHuman, which the HTTP API cannot call.
 */
function buildAddSource(attested: boolean): OpDef {
  return {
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
      noCredentials(meta.locator.value, "source.locator.value");
      const snap = o.obj("snapshot");
      if (!attested) {
        const forged = ATTESTED_SNAPSHOT_FIELDS.filter((field) => snap.has(field));
        if (forged.length > 0) {
          throw reject(
            "STRUCTURAL_VIOLATION",
            `snapshot.${forged.join(", snapshot.")} may only be set by server-side ingestion`,
          );
        }
      }
      const snapshot = {
        retrieved_at: snap.str("retrieved_at"),
        parser_version: snap.str("parser_version"),
        rights: snap.str("rights"),
        retention_notes: snap.optStr("retention_notes"),
        media_type: snap.str("media_type"),
        text: snap.str("text"),
        content_hash: snap.optStr("content_hash"),
        raw_sha256: snap.optStr("raw_sha256"),
      };
      if (snapshot.raw_sha256 !== null && !SHA256_HEX.test(snapshot.raw_sha256)) {
        throw reject("PAYLOAD_INVALID", "snapshot.raw_sha256 must be 64 lowercase hex digits");
      }
      let snapshotLocator: Record<string, unknown> | null = null;
      if (snap.has("locator")) {
        const l = snap.obj("locator");
        snapshotLocator = {
          kind: l.oneOf("kind", ["url", "file", "text"] as const),
          value: l.str("value"),
          final_url: l.optStr("final_url"),
          status: l.optInt("status"),
          content_type: l.optStr("content_type"),
          fetched_at: l.optStr("fetched_at"),
        };
        l.done();
        noCredentials(snapshotLocator["value"] as string, "snapshot.locator.value");
        noCredentials(snapshotLocator["final_url"] as string | null, "snapshot.locator.final_url");
      }
      const structure = snap.has("structure")
        ? readStructure(snap.any("structure"), snapshot.text.length)
        : null;
      const issues = snap.has("parse_issues")
        ? readParseIssues(
            snap.arr("parse_issues"),
            snapshot.text.length,
            structure?.blocks.length ?? 0,
          )
        : null;
      snap.done();
      o.done();
      const identities = identitiesOf(meta.locator, meta.identifiers);
      return {
        writes: [
          { kind: "SourceSnapshot", id: snapshotId, mode: "create" },
          { kind: "Source", id: sourceId, mode: existing === null ? "create" : "update" },
        ],
        resourceId: sourceId,
        async run(ctx) {
          const hash = sha256(snapshot.text);
          if (snapshot.content_hash !== null && snapshot.content_hash !== hash) {
            throw reject(
              "PAYLOAD_INVALID",
              "snapshot.content_hash does not match the supplied text",
            );
          }
          const tx = ctx.tx;
          const ws = ctx.env.workspace_id;
          let rawContent: Buffer | null = null;
          if (snapshot.raw_sha256 !== null) {
            const bytes = await tx.frozenIngestionRaw(
              ws,
              ctx.env.actor.id,
              ctx.env.idempotency_key,
            );
            if (bytes === null) {
              throw reject("PAYLOAD_INVALID", "the frozen raw content for this request is missing");
            }
            if (createHash("sha256").update(bytes).digest("hex") !== snapshot.raw_sha256) {
              throw reject(
                "PAYLOAD_INVALID",
                "snapshot.raw_sha256 does not match the frozen content",
              );
            }
            rawContent = bytes;
          }
          if (existing !== null) {
            await ctx.require("Source", sourceId);
          }
          if (identities.length > 0) {
            await claimIdentities(
              tx,
              ws,
              sourceId,
              existing === null,
              identities,
              ctx.env.operation_id,
            );
          }
          if (await ctx.current("SourceSnapshot", snapshotId)) {
            throw conflict("ALREADY_EXISTS", [
              { kind: "SourceSnapshot", id: snapshotId, revision: 1 },
            ]);
          }
          const extras =
            snapshotLocator !== null ||
            rawContent !== null ||
            structure !== null ||
            issues !== null;
          if (!extras) {
            await ctx.create("SourceSnapshot", snapshotId, {
              source_id: sourceId,
              retrieved_at: snapshot.retrieved_at,
              content_hash: hash,
              parser_version: snapshot.parser_version,
              rights: snapshot.rights,
              retention_notes: snapshot.retention_notes,
              content: { media_type: snapshot.media_type, text: snapshot.text },
            });
          } else {
            await tx.insertIngestedSnapshot({
              workspace_id: ws,
              id: snapshotId,
              source_id: sourceId,
              retrieved_at: snapshot.retrieved_at,
              content_hash: hash,
              parser_version: snapshot.parser_version,
              rights: snapshot.rights,
              retention_notes: snapshot.retention_notes,
              media_type: snapshot.media_type,
              text: snapshot.text,
              created_by: { kind: ctx.env.actor.kind, id: ctx.env.actor.id },
              created_operation_id: ctx.env.operation_id,
              locator: snapshotLocator,
              raw_content: rawContent,
              structure,
              parse_issues: issues,
            });
            ctx.results.push({ kind: "SourceSnapshot", id: snapshotId, revision: 1 });
          }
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
}

export const addSource: OpDef = buildAddSource(false);
/** Trusted-ingestion variant; never registered for public submission. */
export const addSourceAttested: OpDef = buildAddSource(true);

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
