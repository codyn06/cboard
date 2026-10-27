import { newId, type Uuid } from "@cboard/contracts";
import { matchQuote } from "@cboard/operation-service";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { World, creating, mutating } from "./harness.js";

let w: World;
beforeAll(async () => {
  w = await World.create();
});
afterAll(async () => {
  await w.close();
});

describe("matchQuote", () => {
  it("never picks a nearest candidate", () => {
    expect(matchQuote("abc def abc", "abc", null, null)).toBeNull();
    expect(matchQuote("abc def abc", "abc", null, " def")).toEqual({ start: 0, end: 3 });
    expect(matchQuote("abc def", "xyz", null, null)).toBeNull();
    expect(matchQuote("aaa", "aa", null, null)).toBeNull();
  });
});

describe("INV-1 and EV-03 append-only history", () => {
  it("INV1_truncate_refused: runtime lacks TRUNCATE; even the owner is refused on immutable tables", async () => {
    for (const table of ["source_snapshots", "claim_revisions", "operations", "stroke_chunks"]) {
      await expect(w.runtimePool.query(`TRUNCATE ${table}`)).rejects.toMatchObject({
        code: "42501",
      });
      await expect(w.owner.query(`TRUNCATE ${table} CASCADE`)).rejects.toMatchObject({
        code: "23000",
      });
    }
    await expect(w.owner.query(`TRUNCATE source_heads CASCADE`)).rejects.toMatchObject({
      code: "23000",
    });
  });

  it("INV1_snapshot_append_only: runtime UPDATE/DELETE refused; new content gets a new ID", async () => {
    const { sourceId, snapshotId } = await w.addSource("first text");
    const runtime = w.runtimePool;
    await expect(
      runtime.query(`UPDATE source_snapshots SET text = '' WHERE id = $1`, [snapshotId]),
    ).rejects.toMatchObject({ code: "42501" });
    await expect(
      runtime.query(`DELETE FROM source_snapshots WHERE id = $1`, [snapshotId]),
    ).rejects.toMatchObject({
      code: "42501",
    });
    // Defense in depth: even the table owner cannot mutate history (trigger).
    await expect(
      w.owner.query(`UPDATE source_snapshots SET text = '' WHERE id = $1`, [snapshotId]),
    ).rejects.toMatchObject({ code: "23000" });
    await expect(
      w.owner.query(`DELETE FROM source_heads WHERE id = $1`, [sourceId]),
    ).rejects.toMatchObject({
      code: "23000",
    });

    const second = newId();
    await w.ok(
      w.envelope(
        "AddSource",
        {
          source_id: sourceId,
          snapshot_id: second,
          expected_source_revision: 1,
          source: { locator: { kind: "text", value: "fixture" }, identifiers: {}, rights: "test" },
          snapshot: {
            retrieved_at: "2026-10-26T00:00:00Z",
            parser_version: "p2",
            rights: "test",
            media_type: "text/plain",
            text: "second text",
          },
        },
        { targets: [creating(second, "SourceSnapshot"), mutating(sourceId, "Source", 1)] },
      ),
    );
    expect((await w.revision("SourceSnapshot", snapshotId, 1))["content"]).toEqual({
      media_type: "text/plain",
      text: "first text",
    });
    expect((await w.head("Source", sourceId)).content["latest_snapshot_id"]).toBe(second);
  });

  it("EV03_claim_revision_append_only: revision n is unchanged after n+1", async () => {
    const claim = w.claimEnvelope("original text");
    await w.ok(claim.envelope);
    const before = await w.revision("ClaimRevision", claim.revisionId, 1);
    const nextRevision = newId();
    await w.ok(
      w.envelope(
        "ReviseClaim",
        { claim_id: claim.claimId, claim_revision_id: nextRevision, text: "revised", scope: "all" },
        { targets: [mutating(claim.claimId, "Claim", 1), creating(nextRevision, "ClaimRevision")] },
      ),
    );
    expect(await w.revision("ClaimRevision", claim.revisionId, 1)).toEqual(before);
    expect((await w.revision("ClaimRevision", nextRevision, 1))["revision"]).toBe(2);
    expect((await w.head("Claim", claim.claimId)).revision).toBe(2);
  });
});

describe("excerpt verification (EV excerpt anchors)", () => {
  it("EV_excerpt_absent_quote_unresolved", async () => {
    const { snapshotId } = await w.addSource("The cat sat on the mat.");
    const excerpt = w.excerptEnvelope(snapshotId, "dog barked");
    await w.ok(excerpt.envelope);
    const row = (await w.head("Excerpt", excerpt.excerptId)).content;
    expect(row["anchor_state"]).toBe("unresolved");
    expect(row["start_offset"]).toBeNull();
    expect(row["end_offset"]).toBeNull();
  });

  it("EV_excerpt_ambiguous_quote_unresolved, then resolves with a disambiguating prefix", async () => {
    const text = "red apple and green apple";
    const { snapshotId } = await w.addSource(text);
    const ambiguous = w.excerptEnvelope(snapshotId, "apple");
    await w.ok(ambiguous.envelope);
    expect((await w.head("Excerpt", ambiguous.excerptId)).content["anchor_state"]).toBe(
      "unresolved",
    );

    const disambiguated = w.excerptEnvelope(snapshotId, "apple", { prefix: "green " });
    await w.ok(disambiguated.envelope);
    const row = (await w.head("Excerpt", disambiguated.excerptId)).content;
    expect(row["anchor_state"]).toBe("resolved");
    expect(row["start_offset"]).toBe(text.lastIndexOf("apple"));
    expect(row["end_offset"]).toBe(text.length);
  });

  it("an unresolved excerpt cannot support a relationship", async () => {
    const { snapshotId } = await w.addSource("some text");
    const excerpt = w.excerptEnvelope(snapshotId, "missing quote");
    await w.ok(excerpt.envelope);
    const claim = w.claimEnvelope("claim");
    await w.ok(claim.envelope);
    const rel = w.relationshipEnvelope(excerpt.excerptId, claim.claimId, 1);
    const receipt = await w.call(rel.envelope);
    expect(receipt).toMatchObject({ outcome: "REJECTED", reason_code: "STRUCTURAL_VIOLATION" });
  });
});

describe("COL-02 and envelope rules", () => {
  it("COL02_stale_precondition_conflicted: reports current revisions and writes nothing", async () => {
    const claim = w.claimEnvelope("claim");
    await w.ok(claim.envelope);
    const first = newId();
    await w.ok(
      w.envelope(
        "ReviseClaim",
        { claim_id: claim.claimId, claim_revision_id: first, text: "r2", scope: "all" },
        { targets: [mutating(claim.claimId, "Claim", 1), creating(first, "ClaimRevision")] },
      ),
    );
    const commits = await w.commits();
    const outbox = await w.outbox();
    const revisions = await w.revisions();

    const stale = newId();
    const receipt = await w.call(
      w.envelope(
        "ReviseClaim",
        { claim_id: claim.claimId, claim_revision_id: stale, text: "stale", scope: "all" },
        { targets: [mutating(claim.claimId, "Claim", 1), creating(stale, "ClaimRevision")] },
      ),
    );
    expect(receipt).toMatchObject({ outcome: "CONFLICTED", reason_code: "STALE_PRECONDITION" });
    if (receipt.outcome === "CONFLICTED") {
      expect(receipt.current_revisions).toContainEqual({
        kind: "Claim",
        id: claim.claimId,
        revision: 2,
      });
    }
    expect([await w.commits(), await w.outbox(), await w.revisions()]).toEqual([
      commits,
      outbox,
      revisions,
    ]);
  });

  it("rejects unknown payload fields and an action that does not match the operation", async () => {
    const claim = w.claimEnvelope("x");
    const extra = {
      ...claim.envelope,
      payload: { ...(claim.envelope.payload as object), sneaky: true },
    };
    expect(await w.call(extra)).toMatchObject({
      outcome: "REJECTED",
      reason_code: "PAYLOAD_INVALID",
    });

    const cheaper = {
      ...claim.envelope,
      authz_context: { ...claim.envelope.authz_context, action: "propose" },
    };
    expect(await w.call(cheaper)).toMatchObject({
      outcome: "REJECTED",
      reason_code: "ENVELOPE_INVALID",
    });
  });

  it("rejects an actor that is not a workspace member and omitted targets", async () => {
    const stranger = { kind: "human" as const, id: newId(), job_id: null };
    const claim = w.claimEnvelope("x", stranger);
    expect(await w.call(claim.envelope)).toMatchObject({
      outcome: "REJECTED",
      reason_code: "UNAUTHENTICATED",
    });

    const missingTargets = w.envelope("CreateClaim", {
      claim_id: newId(),
      claim_revision_id: newId(),
      text: "t",
      scope: "all",
    });
    expect(await w.call(missingTargets)).toMatchObject({
      outcome: "REJECTED",
      reason_code: "ENVELOPE_INVALID",
    });
  });
});

describe("idempotency", () => {
  it("idempotency_one_commit: sequential and concurrent duplicates yield one commit; altered payload rejected", async () => {
    const claim = w.claimEnvelope("idempotent");
    const key = `key-${newId()}`;
    const original = { ...claim.envelope, idempotency_key: key };
    const before = { commits: await w.commits(), outbox: await w.outbox() };

    const first = await w.ok(original);
    const replay = await w.ok({ ...original, operation_id: newId() });
    expect(replay.commit_id).toBe(first.commit_id);
    expect(replay.commit_sequence).toBe(first.commit_sequence);
    expect(await w.commits()).toBe(before.commits + 1);
    expect(await w.outbox()).toBe(before.outbox + 1);

    const altered = await w.call({
      ...original,
      operation_id: newId(),
      payload: { ...(original.payload as object), text: "different" },
    });
    expect(altered).toMatchObject({ outcome: "REJECTED", reason_code: "IDEMPOTENCY_KEY_REUSED" });

    const racing = w.claimEnvelope("racing");
    const racingKey = `key-${newId()}`;
    const receipts = await Promise.all(
      Array.from({ length: 6 }, () =>
        w.call({ ...racing.envelope, operation_id: newId(), idempotency_key: racingKey }),
      ),
    );
    const commitIds = new Set(
      receipts.map((r) => (r.outcome === "ACCEPTED" ? r.commit_id : r.outcome)),
    );
    expect(commitIds.size).toBe(1);
    expect(await w.commits()).toBe(before.commits + 2);
    expect(await w.revisions("Claim")).toBeGreaterThan(0);
  });

  it("replays a rejected receipt for the same key", async () => {
    const claim = w.claimEnvelope("x");
    const bad = { ...claim.envelope, payload: { nope: 1 }, idempotency_key: `key-${newId()}` };
    const first = await w.call(bad);
    const second = await w.call({ ...bad, operation_id: newId() });
    expect(first).toMatchObject({ outcome: "REJECTED" });
    expect(second).toEqual(first);
  });
});

describe("transient outcomes are not cached (Q2)", () => {
  it("idempotency_transient_not_cached: retry exhaustion and infrastructure errors leave the key free", async () => {
    const claim = w.claimEnvelope("transient");
    const original = { ...claim.envelope, idempotency_key: `key-${newId()}` };
    const before = await w.commits();

    w.useHooks({
      beforeRecheck: () => Promise.reject(Object.assign(new Error("forced"), { code: "40001" })),
    });
    expect(await w.call(original)).toMatchObject({
      outcome: "CONFLICTED",
      reason_code: "SERIALIZATION_RETRY_EXHAUSTED",
    });
    w.useHooks({ beforeRecheck: () => Promise.reject(new Error("connection terminated")) });
    await expect(w.call({ ...original, operation_id: newId() })).rejects.toThrow(
      "connection terminated",
    );
    expect(
      await w.count(
        `SELECT count(*) AS n FROM operations WHERE workspace_id = $1 AND idempotency_key = $2`,
        [w.workspace, original.idempotency_key],
      ),
    ).toBe(0);

    w.useHooks({});
    const retried = await w.ok({ ...original, operation_id: newId() });
    expect(retried.results.map((r) => r.kind)).toEqual(["ClaimRevision", "Claim"]);
    expect(await w.commits()).toBe(before + 1);
  });
});

describe("review", () => {
  it("T14_INV9_INV18_human_review_only: agents are denied; a human records changes_requested", async () => {
    const graph = await w.seedGraph(1);
    const relId = graph.relationshipIds[0] as string & { __brand: "Uuid" };
    const review = (actor = w.human, judgment = "reviewed") => {
      const reviewId = newId();
      return w.envelope(
        "RecordReview",
        {
          review_id: reviewId,
          target: { kind: "EvidenceRelationship", id: relId, revision: 1 },
          judgment,
        },
        {
          actor,
          targets: [creating(reviewId, "Review"), mutating(relId, "EvidenceRelationship", 1)],
        },
      );
    };
    const reviews = await w.revisions("Review");
    expect(await w.call(review(w.agent))).toMatchObject({
      outcome: "REJECTED",
      reason_code: "AUTHORIZATION_DENIED",
    });
    expect(await w.revisions("Review")).toBe(reviews);
    expect((await w.head("EvidenceRelationship", relId)).content["review_status"]).toBe(
      "unreviewed",
    );

    await w.ok(review(w.human, "changes_requested"));
    const head = await w.head("EvidenceRelationship", relId);
    expect(head.revision).toBe(2);
    expect(head.content["review_status"]).toBe("changes_requested");
    expect(await w.revisions("Review")).toBe(reviews + 1);
  });

  it("T6_EV05_relationship_reassessment: three relationships flagged, review_status untouched", async () => {
    const graph = await w.seedGraph(3);
    const reviewedId = graph.relationshipIds[0] as Uuid;
    const reviewId = newId();
    await w.ok(
      w.envelope(
        "RecordReview",
        {
          review_id: reviewId,
          target: { kind: "EvidenceRelationship", id: reviewedId, revision: 1 },
          judgment: "reviewed",
        },
        {
          targets: [creating(reviewId, "Review"), mutating(reviewedId, "EvidenceRelationship", 1)],
        },
      ),
    );
    const next = newId();
    await w.ok(
      w.envelope(
        "ReviseClaim",
        { claim_id: graph.claimId, claim_revision_id: next, text: "revised claim", scope: "all" },
        { targets: [mutating(graph.claimId, "Claim", 1), creating(next, "ClaimRevision")] },
      ),
    );
    for (const id of graph.relationshipIds) {
      const reviewed = id === reviewedId;
      const head = await w.head("EvidenceRelationship", id);
      expect(head.revision).toBe(reviewed ? 3 : 2);
      expect(head.content["assessment_state"]).toBe("needs_reassessment");
      expect(head.content["review_status"]).toBe(reviewed ? "reviewed" : "unreviewed");
      const original = await w.revision("EvidenceRelationship", id, 1);
      expect(original["review_status"]).toBe("unreviewed");
      expect(original["assessment_state"]).toBe("current");
      expect(original["claim_ref"]).toEqual({ id: graph.claimId, revision: 1 });
    }
    expect((await w.head("Claim", graph.claimId)).content["current_revision"]).toBe(2);
  });
});
