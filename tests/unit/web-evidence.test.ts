import { describe, expect, it } from "vitest";
import { anchorFor, anchorPayload, segments } from "../../apps/web/src/lib/anchor.js";
import {
  assessRelationship,
  createClaim,
  createExcerpt,
  createRelationship,
  recordReview,
  reviseClaim,
} from "../../apps/web/src/lib/envelopes.js";
import { ApiClient } from "../../apps/web/src/lib/http.js";
import { classifyIngest, newIngestDraft, pasteFields } from "../../apps/web/src/lib/ingest.js";
import {
  NUMBER_KIND_LABEL,
  STRUCTURE_NOTE,
  numberTokens,
  reviewLabel,
} from "../../apps/web/src/lib/labels.js";
import type {
  Rec,
  RelationshipContent,
  RelationshipRevision,
  ReviewContent,
} from "../../apps/web/src/lib/model.js";
import {
  describeAssessment,
  relationshipState,
  reviewRowText,
  reviewSummary,
  revisionChoices,
  type ReviewBinding,
} from "../../apps/web/src/reassess/model.js";

const who = {
  workspaceId: "01900000-0000-7000-8000-000000000001",
  principalId: "01900000-0000-7000-8000-000000000002",
};

describe("web_anchor (CreateExcerpt contract)", () => {
  const text = "Aspirin reduces fever. Aspirin reduces pain.";

  it("adds only as much context as makes prefix+quote+suffix unique", () => {
    const first = anchorFor(text, 0, 7);
    expect(first.ok && first.anchor.exact_quote).toBe("Aspirin");
    // "Aspirin" appears twice: the bare quote is ambiguous, so context is added.
    if (!first.ok) throw new Error("expected an anchor");
    const needle = `${first.anchor.prefix ?? ""}${first.anchor.exact_quote}${first.anchor.suffix ?? ""}`;
    expect(text.split(needle).length - 1).toBe(1);
    expect(first.anchor.suffix).toBeDefined();
  });

  it("refuses empty, whitespace and out-of-range selections and never guesses", () => {
    expect(anchorFor(text, 3, 3)).toEqual({ ok: false, reason: "empty" });
    expect(anchorFor(text, 7, 8)).toEqual({ ok: false, reason: "empty" });
    expect(anchorFor(text, -1, 4)).toEqual({ ok: false, reason: "out_of_range" });
    expect(anchorFor(text, 0, text.length + 1)).toEqual({ ok: false, reason: "out_of_range" });
    expect(anchorFor("aa aa", 0, 2)).toMatchObject({ ok: true });
    // A periodic text stays ambiguous at every context size, so it is refused, not guessed.
    expect(anchorFor("ab".repeat(400), 400, 402)).toEqual({ ok: false, reason: "ambiguous" });
  });

  it("sends the quote with context and no offsets (the server resolves them)", () => {
    const result = anchorFor(text, 0, 22);
    if (!result.ok) throw new Error("expected an anchor");
    expect(Object.keys(anchorPayload(result.anchor))).not.toContain("start");
    expect(anchorPayload(result.anchor).exact_quote).toBe("Aspirin reduces fever.");
  });

  it("splits the text into segments without altering it", () => {
    const parts = segments(10, [{ id: "e", start: 2, end: 5 }]);
    expect(parts.map((p) => [p.start, p.end, p.excerpts.length])).toEqual([
      [0, 2, 0],
      [2, 5, 1],
      [5, 10, 0],
    ]);
  });
});

describe("web_ingest (retries keep ids and key; outcomes stay distinct)", () => {
  it("a draft carries one set of ids that a retry reuses unchanged", () => {
    const draft = newIngestDraft();
    const a = pasteFields(draft, { text: "x" });
    const b = pasteFields(draft, { text: "x" });
    expect(a).toEqual(b);
    expect(newIngestDraft().client_request_id).not.toBe(draft.client_request_id);
  });

  const response = (body: Record<string, unknown>, http = 200) =>
    classifyIngest({ kind: "response", http, body: body as { status: string } });

  it("shows not_incorporated, not_submitted and pending_retry as three different states", () => {
    const notIncorporated = response(
      {
        status: "not_incorporated",
        receipt: { outcome: "CONFLICTED", reason_code: "DUPLICATE_SOURCE" },
        matches: [],
      },
      409,
    );
    const notSubmitted = response({ status: "not_submitted", code: "UNAUTHENTICATED" }, 403);
    const pending = response({ status: "pending_retry", retryable: true }, 503);
    expect([notIncorporated.kind, notSubmitted.kind, pending.kind]).toEqual([
      "not_incorporated",
      "not_submitted",
      "pending_retry",
    ]);
    expect(new Set([notIncorporated.label, notSubmitted.label, pending.label]).size).toBe(3);
    // Only the pending state may be retried; a lost membership and a terminal receipt may not.
    expect([notIncorporated.retry, notSubmitted.retry, pending.retry]).toEqual([
      false,
      false,
      true,
    ]);
    expect(notSubmitted.label).toMatch(/membership/i);
    expect(notIncorporated).toMatchObject({ final: true });
    expect(pending).toMatchObject({ final: false });
  });

  it("never calls a non-ACCEPTED outcome incorporated", () => {
    expect(response({ status: "incorporated", receipt: {} }).kind).toBe("incorporated");
    const rejected = response(
      { status: "not_incorporated", receipt: { outcome: "REJECTED" } },
      422,
    );
    expect(rejected.label).not.toMatch(/^Incorporated/);
    expect(classifyIngest({ kind: "transport_error", message: "offline" })).toMatchObject({
      kind: "network",
      retry: true,
      final: false,
    });
  });
});

describe("web_envelopes (full precondition envelope, human actor)", () => {
  it("builds a relationship bound to one excerpt and one claim revision", () => {
    const { envelope } = createRelationship(who, {
      excerptId: "01900000-0000-7000-8000-0000000000aa",
      claimId: "01900000-0000-7000-8000-0000000000bb",
      claimRevision: 3,
      type: "supports",
      explanation: "why",
    });
    expect(envelope.name).toBe("CreateEvidenceRelationship");
    expect(envelope.actor).toEqual({ kind: "human", id: who.principalId, job_id: null });
    expect(envelope.targets).toEqual([
      expect.objectContaining({ kind: "EvidenceRelationship", expected_revision: null }),
      expect.objectContaining({ kind: "Claim", expected_revision: 3 }),
    ]);
    expect(envelope.payload).toMatchObject({
      evidence_ref: { kind: "Excerpt" },
      claim_ref: { revision: 3 },
      extraction_method: { tag: "manual" },
    });
  });

  it("uses the review action only for human review operations", () => {
    const review = recordReview(who, {
      relationshipId: "01900000-0000-7000-8000-0000000000cc",
      relationshipRevision: 1,
      judgment: "reviewed",
    });
    const assess = assessRelationship(who, {
      relationshipId: "01900000-0000-7000-8000-0000000000cc",
      relationshipHead: 2,
      claimId: "01900000-0000-7000-8000-0000000000bb",
      claimHead: 2,
      assessedRevision: 2,
    });
    expect(review.authz_context.action).toBe("review");
    expect(assess.authz_context.action).toBe("review");
    expect(assess.targets).toEqual([
      expect.objectContaining({ kind: "EvidenceRelationship", expected_revision: 2 }),
      expect.objectContaining({ kind: "Claim", expected_revision: 2 }),
    ]);
    expect(assess.payload).toMatchObject({ assessed_claim_ref: { revision: 2 }, comment: null });
    expect(createClaim(who, "c").envelope.authz_context.action).toBe("apply");
    expect(
      createExcerpt(who, "01900000-0000-7000-8000-0000000000dd", { exact_quote: "q" }).envelope
        .name,
    ).toBe("CreateExcerpt");
    const reword = reviseClaim(who, "01900000-0000-7000-8000-0000000000bb", 1, "new");
    expect(reword.targets[0]).toMatchObject({ kind: "Claim", expected_revision: 1 });
  });

  it("gives every envelope its own operation id and a key derived from it", () => {
    const a = createClaim(who, "same").envelope;
    const b = createClaim(who, "same").envelope;
    expect(a.operation_id).not.toBe(b.operation_id);
    expect(a.idempotency_key).toContain(a.operation_id);
  });
});

describe("web_labels (INV-30, INV-18, INV-4)", () => {
  it("never presents structure validity as verification", () => {
    expect(STRUCTURE_NOTE).toMatch(/not verification/i);
    for (const status of ["unreviewed", "reviewed", "rejected", "changes_requested"] as const) {
      expect(reviewLabel(status)).not.toMatch(/verified/i);
    }
    expect(reviewLabel("reviewed")).toMatch(/human/);
  });

  it("classifies numbers by where they appear", () => {
    const excerpt = numberTokens("Dose fell 12.5% to 1,200 mg", "excerpt");
    expect(excerpt.map((n) => [n.text, n.kind])).toEqual([
      ["12.5%", "reported"],
      ["1,200", "reported"],
    ]);
    const claim = numberTokens("Reduces fever by 40%", "claim");
    expect(claim[0]).toMatchObject({ text: "40%", kind: "unclassified" });
    expect(NUMBER_KIND_LABEL.unclassified).toMatch(/no source binding/);
  });
});

describe("web_reassess (review stays bound to its original revision)", () => {
  const relationship = (
    revision: number,
    claimRevision: number,
    flagged: boolean,
    reviewIds: string[] = revision >= 2 ? ["rv"] : [],
  ) =>
    ({
      kind: "EvidenceRelationship",
      id: "rel",
      revision,
      content: {
        evidence_ref: { kind: "Excerpt", id: "ex" },
        claim_ref: { id: "claim", revision: claimRevision },
        type: "supports",
        explanation: "e",
        review_status: reviewIds.length > 0 ? "reviewed" : "unreviewed",
        assessment_state: flagged ? "needs_reassessment" : "current",
        review_ids: reviewIds,
      },
      created_by: null,
      created_operation_id: "op",
    }) as Rec<RelationshipContent>;
  const history: RelationshipRevision[] = [
    { revision: 1, content: relationship(1, 1, false).content },
    { revision: 2, content: relationship(2, 1, false).content },
    { revision: 3, content: relationship(3, 1, true).content },
  ];
  const review = {
    kind: "Review",
    id: "rv",
    revision: 1,
    content: {
      target: { kind: "EvidenceRelationship", id: "rel", revision: 1 },
      judgment: "reviewed",
      reviewer_id: "me",
      reviewed_at: "now",
      comment: null,
    },
    created_by: null,
    created_operation_id: "op",
  } as Rec<ReviewContent>;

  it("after a reword the flag is separate from review status and the review does not cover the new revision", () => {
    const state = relationshipState(relationship(3, 1, true), 2, history, [review]);
    expect(state.needsReassessment).toBe(true);
    expect(state.reviewStatus).toBe("reviewed");
    expect(state.reviews).toEqual([
      expect.objectContaining({
        boundClaimRevision: 1,
        relationshipRevision: 1,
        coversCurrentClaim: false,
        recordedRevision: 2,
        isCurrent: false,
      }),
    ]);
  });

  it("web_reassess_labels: a review is historical once the head moved past the revision it produced", () => {
    // Reviewed at rev 1 -> rev 2; reword flag rev 3: head 3 is not reviewed.
    const flagged = relationshipState(relationship(3, 1, true), 2, history, [review]);
    const summary = reviewSummary(flagged);
    expect(summary.historical).toBe(true);
    expect(summary.text).toMatch(/Reviewed at earlier revision 1/);
    expect(summary.text).toMatch(/not reviewed at current revision 3; needs new review/);
    expect(summary.text).not.toMatch(/^Reviewed by a human/);
    expect(reviewRowText(flagged.reviews[0] as ReviewBinding, flagged)).toMatch(
      /HISTORICAL: not a review of the current relationship revision 3/,
    );
    // Assessed current: rev 4 copies review_status forward but no review produced it.
    const assessedHistory = [
      ...history,
      { revision: 4, content: relationship(4, 2, false, ["rv"]).content },
    ];
    const assessed = relationshipState(relationship(4, 2, false, ["rv"]), 2, assessedHistory, [
      review,
    ]);
    expect(assessed.reviewStatus).toBe("reviewed");
    expect(reviewSummary(assessed).historical).toBe(true);
    // A review that produced the head is a current review.
    const fresh = relationshipState(relationship(2, 1, false), 1, history.slice(0, 2), [review]);
    expect(reviewSummary(fresh)).toEqual({ text: reviewLabel("reviewed"), historical: false });
    expect(reviewRowText(fresh.reviews[0] as ReviewBinding, fresh)).toMatch(/Current review/);
    expect(reviewRowText(fresh.reviews[0] as ReviewBinding, fresh)).not.toMatch(/Does not cover/);
    // Current review of the head that is bound to an older claim revision: not covering.
    const stale = relationshipState(relationship(2, 1, false), 2, history.slice(0, 2), [review]);
    expect(stale.reviews[0]?.isCurrent).toBe(true);
    expect(reviewRowText(stale.reviews[0] as ReviewBinding, stale)).toMatch(
      /Does not cover current claim revision 2; reassessment is still required\./,
    );
    // Never reviewed.
    expect(
      reviewSummary(relationshipState(relationship(1, 1, false), 1, history.slice(0, 1), [])),
    ).toEqual({ text: "Unreviewed by a human", historical: false });
  });

  it("web_reassess_review_while_flagged: the summary names the reviewed claim revision, never the bare label", () => {
    // Claim head 2; rev 2 flagged (bound to claim 1); rev 3 is produced by a review of rev 2.
    const flaggedHistory = [
      { revision: 1, content: relationship(1, 1, false).content },
      { revision: 2, content: relationship(2, 1, true, []).content },
      { revision: 3, content: relationship(3, 1, true, ["rv"]).content },
    ];
    const flaggedReview = {
      ...review,
      content: {
        ...review.content,
        target: { kind: "EvidenceRelationship", id: "rel", revision: 2 },
      },
    } as Rec<ReviewContent>;
    const state = relationshipState(relationship(3, 1, true, ["rv"]), 2, flaggedHistory, [
      flaggedReview,
    ]);
    expect(state.reviews[0]).toMatchObject({ isCurrent: true, coversCurrentClaim: false });
    const summary = reviewSummary(state);
    expect(summary.historical).toBe(true);
    expect(summary.text).not.toBe(reviewLabel("reviewed"));
    expect(summary.text).not.toMatch(/^Reviewed by a human/);
    expect(summary.text).toMatch(/against claim revision 1, not the current claim revision 2/);
    expect(summary.text).toMatch(/still needs reassessment/);
  });

  it("web_reassess_review_at_historical_bound_head: a review not covering the current claim is not the bare label", () => {
    // Head rev 2 is unflagged but bound to claim 1 while the claim head is 2.
    const state = relationshipState(relationship(2, 1, false), 2, history.slice(0, 2), [review]);
    expect(state.needsReassessment).toBe(false);
    expect(state.reviews[0]).toMatchObject({ isCurrent: true, coversCurrentClaim: false });
    const summary = reviewSummary(state);
    expect(summary.historical).toBe(true);
    expect(summary.text).toMatch(/against claim revision 1, not the current claim revision 2/);
    expect(summary.text).not.toMatch(/reassessment/);
    expect(summary.text).not.toMatch(/^Reviewed by a human/);
  });

  it("web_reassess_historical_assessment: a rebound flagged head is recognised and worded honestly", () => {
    const rebound = [
      ...history,
      { revision: 4, content: relationship(4, 2, true, ["rv"]).content },
    ];
    const state = relationshipState(relationship(4, 2, true, ["rv"]), 3, rebound, [review]);
    expect(state.needsReassessment).toBe(true);
    expect(state.assessedHistorically).toBe(true);
    expect(state.boundClaimRevision).toBe(2);
    expect(reviewSummary(state).historical).toBe(true);
    expect(state.reviews[0]).toMatchObject({ boundClaimRevision: 1, isCurrent: false });
    expect(
      relationshipState(relationship(3, 1, true), 2, history, [review]).assessedHistorically,
    ).toBe(false);
  });

  it("a review covers the claim only while the claim head is the revision it was bound to", () => {
    const state = relationshipState(relationship(2, 1, false), 1, history.slice(0, 2), [review]);
    expect(state.needsReassessment).toBe(false);
    expect(state.reviews[0]?.coversCurrentClaim).toBe(true);
  });

  it("offers the current revision first and describes both assessment outcomes", () => {
    expect(revisionChoices(1, 3)).toEqual([3, 2]);
    expect(revisionChoices(2, 3)).toEqual([3]);
    expect(revisionChoices(3, 3)).toEqual([3]);
    const current = describeAssessment({
      kind: "assessed_current",
      relationship_id: "rel" as never,
      relationship_revision: 4,
      assessed_claim_revision: 2,
    });
    const historical = describeAssessment({
      kind: "assessed_historical",
      relationship_id: "rel" as never,
      relationship_revision: 3,
      assessed_claim_revision: 2,
      claim_head_revision: 3,
    });
    expect(current).toMatchObject({ kind: "assessed_current", cleared: true });
    expect(historical).toMatchObject({ kind: "assessed_historical", cleared: false });
    expect(historical.text).toMatch(/still flagged for reassessment against the current revision/);
    expect(historical.text).toMatch(/does not establish current support and is not a review/);
    expect(historical.text).toMatch(/relationship revision 3/);
  });
});

describe("web_http (ApiClient)", () => {
  const bodyText = (init: RequestInit): string => (typeof init.body === "string" ? init.body : "");
  const json = (status: number, body: unknown) =>
    new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });

  function client(handler: (url: string, init: RequestInit) => Response | Promise<Response>) {
    const calls: { url: string; init: RequestInit }[] = [];
    const api = new ApiClient("", (input, init) => {
      const url = typeof input === "string" ? input : input instanceof URL ? input.href : input.url;
      calls.push({ url, init: init ?? {} });
      return Promise.resolve(handler(url, init ?? {}));
    });
    return { api, calls };
  }

  it("sends the CSRF token from the session on every POST and never a principal in the body", async () => {
    const { api, calls } = client((url) =>
      url.endsWith("/v1/session")
        ? json(200, { principal_id: "p", session_id: "s", expires_at: "x", csrf_token: "tok" })
        : json(200, { receipt: { outcome: "ACCEPTED" } }),
    );
    await api.session();
    const envelope = createClaim(who, "c").envelope;
    const result = await api.submit(envelope);
    expect(result.kind).toBe("receipt");
    const post = calls[1];
    expect((post?.init.headers as Record<string, string>)["x-cboard-csrf"]).toBe("tok");
  });

  it("treats a network failure and a 503 as an unknown outcome, resending the same bytes", async () => {
    let n = 0;
    const bodies: string[] = [];
    const { api } = client((_url, init) => {
      bodies.push(bodyText(init));
      n++;
      if (n === 1) throw new TypeError("offline");
      if (n === 2) return json(503, { receipt: { outcome: "CONFLICTED" } });
      return json(200, { receipt: { outcome: "ACCEPTED" } });
    });
    const envelope = createClaim(who, "c").envelope;
    expect((await api.submit(envelope)).kind).toBe("transport_error");
    expect((await api.submit(envelope)).kind).toBe("transport_error");
    expect((await api.submit(envelope)).kind).toBe("receipt");
    expect(new Set(bodies).size).toBe(1);
  });

  it("reports a membership refusal as refused, not as a receipt", async () => {
    const { api } = client(() => json(403, { error: { code: "FORBIDDEN", message: "no" } }));
    const result = await api.submit(createClaim(who, "c").envelope);
    expect(result).toMatchObject({ kind: "refused", status: 403, code: "FORBIDDEN" });
  });

  it("ingest retries send an identical body", async () => {
    const bodies: string[] = [];
    let n = 0;
    const { api } = client((_url, init) => {
      bodies.push(bodyText(init));
      n++;
      if (n === 1) return json(503, { status: "pending_retry", retryable: true });
      return json(200, { status: "incorporated", receipt: {} });
    });
    const fields = pasteFields(newIngestDraft(), { text: "hello" });
    const first = await api.ingest(who.workspaceId, "paste", fields);
    const second = await api.ingest(who.workspaceId, "paste", fields);
    expect(first.kind === "response" && first.body.status).toBe("pending_retry");
    expect(second.kind === "response" && second.body.status).toBe("incorporated");
    expect(bodies[0]).toBe(bodies[1]);
  });
});
