import { newId } from "@cboard/contracts";
import type { HumanSubmitter, IngestRequest } from "@cboard/ingest";
import { createHash } from "node:crypto";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import {
  ScriptedSubmitter,
  closeRig,
  expectStatus,
  ledger,
  makeRig,
  sleep,
  type Rig,
  type Row,
} from "./ingest-helpers.js";
import type { Actor } from "./harness.js";

let rig: Rig;
beforeAll(async () => {
  rig = await makeRig();
});
afterAll(async () => {
  await closeRig(rig);
});

const sha = (v: string | Buffer) => createHash("sha256").update(v).digest("hex");

describe("SRC01_input_paths", () => {
  it("pasted text becomes a source with an immutable snapshot, structure and raw bytes", async () => {
    const text = "Alpha paragraph.\n\nBeta paragraph.";
    const request = rig.request({ mode: "text", body: Buffer.from(text) });
    const result = expectStatus(await rig.service().ingest(rig.session(), request), "incorporated");
    expect(result.receipt.results.map((r) => r.kind).sort()).toEqual(["Source", "SourceSnapshot"]);
    const row = (
      await rig.w.owner.query<Row>(
        `SELECT text, content_hash, encode(raw_content, 'hex') AS raw_hex, structure,
                parse_issues, locator FROM source_snapshots WHERE id = $1`,
        [request.snapshot_id],
      )
    ).rows[0] as Row;
    expect(row.text).toBe(text);
    expect(row.content_hash).toBe(sha(text));
    expect(row.raw_hex).toBe(Buffer.from(text).toString("hex"));
    expect(row.structure.blocks).toHaveLength(2);
    expect(row.parse_issues).toEqual([]);
    expect(row.locator.kind).toBe("text");
    expect((await ledger(rig.w, request.idempotency_key))?.state).toBe("committed");
  });

  it("a URL is fetched, parsed, stored with its locator, and its identity is claimed", async () => {
    rig.origin.page("/paper", "<h1>Paper</h1><p>Body text here.</p>");
    const request = rig.request({ mode: "url", body: null, value: rig.origin.url("/paper#top") });
    expectStatus(await rig.service().ingest(rig.session(), request), "incorporated");
    const snap = (
      await rig.w.owner.query<Row>(
        `SELECT text, locator, media_type FROM source_snapshots WHERE id = $1`,
        [request.snapshot_id],
      )
    ).rows[0] as Row;
    expect(snap.text).toBe("Paper\n\nBody text here.");
    expect(snap.media_type).toBe("text/html");
    expect(snap.locator).toMatchObject({
      kind: "url",
      value: rig.origin.url("/paper"),
      status: 200,
    });
    const identity = await rig.w.owner.query<Row>(
      `SELECT scheme, value FROM source_identities WHERE workspace_id = $1 AND source_id = $2`,
      [rig.w.workspace, request.source_id],
    );
    expect(identity.rows).toEqual([{ scheme: "url", value: rig.origin.url("/paper") }]);
  });

  it("a DOI is resolved, claimed as an identifier, and stored as the source identifier", async () => {
    rig.origin.page("/doi/10.5555/abc.def", "<p>Landing page for the DOI.</p>");
    const request = rig.request({ mode: "doi", body: null, value: "doi:10.5555/ABC.def" });
    expectStatus(await rig.service().ingest(rig.session(), request), "incorporated");
    const identity = await rig.w.owner.query<Row>(
      `SELECT scheme, value FROM source_identities WHERE source_id = $1 ORDER BY scheme`,
      [request.source_id],
    );
    expect(identity.rows.map((r) => `${r.scheme}:${r.value}`)).toEqual([
      "doi:10.5555/abc.def",
      "url:https://doi.org/10.5555/abc.def",
    ]);
    const head = await rig.w.head("Source", request.source_id);
    expect(head.content["identifiers"]).toEqual({ doi: "10.5555/abc.def", arxiv: null });
  });

  it("an HTML upload keeps its sanitized filename and a table is marked uncertain", async () => {
    const html = "<table><tr><td>a</td><td>1</td></tr></table>";
    const request = rig.request({
      mode: "upload",
      filename: "..\\evil/dir/data.html",
      media_type: "text/html",
      body: Buffer.from(html),
    });
    expectStatus(await rig.service().ingest(rig.session(), request), "incorporated");
    const snap = (
      await rig.w.owner.query<Row>(
        `SELECT parse_issues, locator FROM source_snapshots WHERE id = $1`,
        [request.snapshot_id],
      )
    ).rows[0] as Row;
    expect(snap.locator).toMatchObject({ kind: "file", value: "data.html" });
    expect(snap.parse_issues.map((i: { code: string }) => i.code)).toEqual([
      "table_header_uncertain",
    ]);
  });

  it("unsupported uploads are stored failures, not sources", async () => {
    const request = rig.request({
      mode: "upload",
      filename: "paper.pdf",
      media_type: "application/pdf",
      body: Buffer.from("%PDF-1.7"),
    });
    const result = expectStatus(await rig.service().ingest(rig.session(), request), "failed");
    expect(result.failure.code).toBe("UNSUPPORTED_MEDIA");
    expect((await ledger(rig.w, request.idempotency_key))?.state).toBe("failed");
  });
});

describe("SRC_auth_before_fetch", () => {
  it("verifies membership before any fetch or ledger row", async () => {
    rig.origin.page("/auth", "<p>auth</p>");
    const stranger = newId();
    const outsider = rig.request({ mode: "url", body: null, value: rig.origin.url("/auth") });
    const result = await rig.service().ingest(rig.session(stranger), outsider);
    expect(result).toMatchObject({ status: "rejected", code: "UNAUTHENTICATED" });
    expect(rig.origin.count("/auth")).toBe(0);
    expect(await ledger(rig.w, outsider.idempotency_key)).toBeUndefined();

    const removed = await rig.w.newHuman();
    await rig.w.removeMember(removed);
    const again = rig.request({ mode: "url", body: null, value: rig.origin.url("/auth") });
    expect(await rig.service().ingest(rig.session(removed.id), again)).toMatchObject({
      status: "rejected",
      code: "UNAUTHENTICATED",
    });
    expect(rig.origin.count("/auth")).toBe(0);
  });

  it("refuses an invalid or over-long value before claiming a key", async () => {
    for (const value of [
      "ftp://example.com/x",
      "not a url",
      `https://example.com/${"a".repeat(8200)}`,
    ]) {
      const request = rig.request({ mode: "url", body: null, value });
      expect(await rig.service().ingest(rig.session(), request)).toMatchObject({
        status: "rejected",
        code: "INVALID_REQUEST",
      });
      expect(await ledger(rig.w, request.idempotency_key)).toBeUndefined();
    }
  });
});

describe("SRC_failure_before_freeze", () => {
  it("a fetch failure is stored, terminal, and never retried automatically", async () => {
    rig.origin.routes.set("/flaky", (res) => {
      res.writeHead(503);
      res.end();
    });
    const request = rig.request({ mode: "url", body: null, value: rig.origin.url("/flaky") });
    const first = expectStatus(await rig.service().ingest(rig.session(), request), "failed");
    expect(first.failure).toMatchObject({ code: "FETCH_STATUS", status: 503 });
    const stored = await ledger(rig.w, request.idempotency_key);
    expect(stored).toMatchObject({ state: "failed", frozen_envelope: null, lease_token: null });

    rig.origin.page("/flaky", "<p>recovered</p>");
    const second = expectStatus(await rig.service().ingest(rig.session(), request), "failed");
    expect(second.failure).toEqual(first.failure);
    expect(rig.origin.count("/flaky")).toBe(1);
    // A deliberate new attempt uses a new key (and ids) and succeeds.
    const fresh = rig.request({ mode: "url", body: null, value: rig.origin.url("/flaky") });
    expectStatus(await rig.service().ingest(rig.session(), fresh), "incorporated");
  });

  it("a document with no readable text is a stored PARSE_FAILED", async () => {
    rig.origin.page("/empty", "<script>var a = 1</script>");
    const request = rig.request({ mode: "url", body: null, value: rig.origin.url("/empty") });
    const result = expectStatus(await rig.service().ingest(rig.session(), request), "failed");
    expect(result.failure.code).toBe("PARSE_FAILED");
  });

  it("blocked fetches are stored failures and send no request", async () => {
    const request = rig.request({
      mode: "url",
      body: null,
      value: "http://169.254.169.254/latest/meta-data/",
    });
    const result = expectStatus(await rig.service().ingest(rig.session(), request), "failed");
    expect(result.failure.code).toBe("FETCH_BLOCKED");
  });
});

describe("SRC_frozen_input", () => {
  it("a frozen request is submitted from its frozen envelope, never re-fetched or replaced", async () => {
    rig.origin.page("/frozen", "<p>original content</p>");
    const request = rig.request({ mode: "url", body: null, value: rig.origin.url("/frozen") });
    const crashing = rig.service({
      hooks: {
        afterFreeze: () => {
          throw new Error("simulated crash after freeze");
        },
      },
    });
    await expect(crashing.ingest(rig.session(), request)).rejects.toThrow(/simulated crash/);
    const frozen = await ledger(rig.w, request.idempotency_key);
    expect(frozen?.state).toBe("frozen");
    expect(Buffer.from(frozen?.raw_hex ?? "", "hex").toString()).toBe("<p>original content</p>");

    rig.origin.page("/frozen", "<p>CHANGED upstream</p>");
    const resumed = expectStatus(
      await rig.service().ingest(rig.session(), request),
      "incorporated",
    );
    expect(rig.origin.count("/frozen")).toBe(1);
    const snap = (
      await rig.w.owner.query<Row>(
        `SELECT text, content_hash FROM source_snapshots WHERE id = $1`,
        [request.snapshot_id],
      )
    ).rows[0] as Row;
    expect(snap.text).toBe("original content");
    expect(resumed.receipt.operation_id).toBe(request.operation_id);
    expect((await ledger(rig.w, request.idempotency_key))?.state).toBe("committed");
  });

  it("a crash after the operation committed replays the receipt and marks the ledger", async () => {
    const request = rig.request({ body: Buffer.from("Crash after commit text.") });
    const crashing = rig.service({
      hooks: {
        afterSubmit: () => {
          throw new Error("simulated crash after submit");
        },
      },
    });
    await expect(crashing.ingest(rig.session(), request)).rejects.toThrow(/after submit/);
    expect((await ledger(rig.w, request.idempotency_key))?.state).toBe("frozen");
    const commitsBefore = await rig.w.commits();
    const resumed = expectStatus(
      await rig.service().ingest(rig.session(), request),
      "incorporated",
    );
    expect(await rig.w.commits()).toBe(commitsBefore);
    expect(resumed.receipt.operation_id).toBe(request.operation_id);
    expect((await ledger(rig.w, request.idempotency_key))?.state).toBe("committed");
  });

  it("a transient submission failure leaves the row frozen and a retry succeeds without re-fetching", async () => {
    rig.origin.page("/transient", "<p>transient</p>");
    const request = rig.request({ mode: "url", body: null, value: rig.origin.url("/transient") });
    const submitter = new ScriptedSubmitter(rig.ops, (call) =>
      call === 1
        ? "throw"
        : call === 2
          ? {
              outcome: "CONFLICTED",
              operation_id: request.operation_id,
              reason_code: "SERIALIZATION_RETRY_EXHAUSTED",
              current_revisions: [],
            }
          : "real",
    );
    const service = rig.service({ submitter });
    expect(await service.ingest(rig.session(), request)).toMatchObject({
      status: "pending_retry",
    });
    expect((await ledger(rig.w, request.idempotency_key))?.state).toBe("frozen");
    expect(await service.ingest(rig.session(), request)).toMatchObject({ status: "pending_retry" });
    expectStatus(await service.ingest(rig.session(), request), "incorporated");
    expect(submitter.calls).toBe(3);
    expect(rig.origin.count("/transient")).toBe(1);
  });

  it("a terminal rejection is reported as not incorporated and is not retried", async () => {
    const request = rig.request({ body: Buffer.from("Terminally rejected text.") });
    const submitter = new ScriptedSubmitter(rig.ops, () => ({
      outcome: "REJECTED",
      operation_id: request.operation_id,
      reason_code: "STRUCTURAL_VIOLATION",
      explanation: "no",
    }));
    const service = rig.service({ submitter });
    const first = expectStatus(await service.ingest(rig.session(), request), "not_incorporated");
    expect(first.receipt).toMatchObject({
      outcome: "REJECTED",
      reason_code: "STRUCTURAL_VIOLATION",
    });
    expect((await ledger(rig.w, request.idempotency_key))?.state).toBe("committed");
    expect(submitter.calls).toBe(1);
  });

  it("a real terminal rejection is replayed from the stored receipt", async () => {
    // SRC-05: a second source claiming a URL another source owns is refused with DUPLICATE_SOURCE.
    rig.origin.page("/owned", "<p>owned page</p>");
    const url = rig.origin.url("/owned");
    const owner = rig.request({ mode: "url", body: null, value: url });
    expectStatus(await rig.service().ingest(rig.session(), owner), "incorporated");
    const request = rig.request({ mode: "url", body: null, value: url });
    const first = expectStatus(
      await rig.service().ingest(rig.session(), request),
      "not_incorporated",
    );
    expect(first.receipt).toMatchObject({ outcome: "CONFLICTED", reason_code: "DUPLICATE_SOURCE" });
    expect(first.matches.map((m) => m.source_id)).toEqual([owner.source_id]);

    const fetches = rig.origin.count("/owned");
    const writes = await rig.w.revisions("Source");
    const snapshots = await rig.w.owner.query<Row>(
      `SELECT count(*)::int AS n FROM source_snapshots`,
    );
    const again = expectStatus(
      await rig.service().ingest(rig.session(), request),
      "not_incorporated",
    );
    expect(again.receipt).toEqual(first.receipt);
    expect(rig.origin.count("/owned")).toBe(fetches);
    expect(await rig.w.revisions("Source")).toBe(writes);
    expect(
      (await rig.w.owner.query<Row>(`SELECT count(*)::int AS n FROM source_snapshots`)).rows,
    ).toEqual(snapshots.rows);
    expect((await ledger(rig.w, request.idempotency_key))?.state).toBe("committed");
  });

  it("SRC05_exact_retry_replays_without_refetch: the same key returns the stored outcome and adds no snapshot", async () => {
    rig.origin.page("/retry", "<p>retry page</p>");
    const request = rig.request({ mode: "url", body: null, value: rig.origin.url("/retry") });
    const first = expectStatus(await rig.service().ingest(rig.session(), request), "incorporated");
    const snapshots = await rig.w.owner.query<Row>(
      `SELECT count(*)::int AS n FROM source_snapshots`,
    );
    const again = expectStatus(await rig.service().ingest(rig.session(), request), "incorporated");
    expect(again.receipt).toEqual(first.receipt);
    expect(rig.origin.count("/retry")).toBe(1);
    expect(
      (await rig.w.owner.query<Row>(`SELECT count(*)::int AS n FROM source_snapshots`)).rows,
    ).toEqual(snapshots.rows);
  });
});

describe("SRC_idempotency_and_leases", () => {
  it("scopes keys to the principal and rejects a key reused for a different request", async () => {
    const other = await rig.w.newHuman();
    const key = `shared-${newId()}`;
    const mine = rig.request({ idempotency_key: key, body: Buffer.from("principal scoped one") });
    const theirs = rig.request({ idempotency_key: key, body: Buffer.from("principal scoped two") });
    expectStatus(await rig.service().ingest(rig.session(), mine), "incorporated");
    expectStatus(await rig.service().ingest(rig.session(other.id), theirs), "incorporated");
    const different = { ...mine, body: Buffer.from("something else entirely") };
    expect(await rig.service().ingest(rig.session(), different)).toMatchObject({
      status: "rejected",
      code: "IDEMPOTENCY_KEY_REUSED",
    });
  });

  it("concurrent claims of one request fetch once and one worker reports in_progress", async () => {
    rig.origin.page("/slow", "<p>slow page</p>", "text/html", 300);
    const request = rig.request({ mode: "url", body: null, value: rig.origin.url("/slow") });
    const [a, b] = await Promise.all([
      rig.service().ingest(rig.session(), request),
      rig.service().ingest(rig.session(), request),
    ]);
    expect([a.status, b.status].sort()).toEqual(["in_progress", "incorporated"]);
    expect(rig.origin.count("/slow")).toBe(1);
    const final = expectStatus(await rig.service().ingest(rig.session(), request), "incorporated");
    expect(final.receipt.operation_id).toBe(request.operation_id);
  });

  it("a crashed claimant's lease expires and exactly one worker takes over", async () => {
    rig.origin.page("/crash", "<p>crash recovery</p>");
    const request = rig.request({ mode: "url", body: null, value: rig.origin.url("/crash") });
    const crashing = rig.service({
      leaseMs: 400,
      hooks: {
        afterClaim: () => {
          throw new Error("simulated crash while claimed");
        },
      },
    });
    await expect(crashing.ingest(rig.session(), request)).rejects.toThrow(/while claimed/);
    expect((await ledger(rig.w, request.idempotency_key))?.state).toBe("claimed");
    expect(await rig.service({ leaseMs: 400 }).ingest(rig.session(), request)).toMatchObject({
      status: "in_progress",
    });
    expect(rig.origin.count("/crash")).toBe(0);

    await sleep(500);
    const results = await Promise.all([
      rig.service({ leaseMs: 5000 }).ingest(rig.session(), request),
      rig.service({ leaseMs: 5000 }).ingest(rig.session(), request),
      rig.service({ leaseMs: 5000 }).ingest(rig.session(), request),
    ]);
    // A loser either sees the live lease (in_progress) or the finished receipt (replay).
    expect(results.every((r) => r.status === "incorporated" || r.status === "in_progress")).toBe(
      true,
    );
    expect(results.some((r) => r.status === "incorporated")).toBe(true);
    expect(
      await rig.w.count(`SELECT count(*) AS n FROM operations WHERE operation_id = $1`, [
        request.operation_id,
      ]),
    ).toBe(1);
    expect(rig.origin.count("/crash")).toBe(1);
  });

  it("a worker that lost its lease cannot freeze or submit", async () => {
    rig.origin.page("/stolen", "<p>stolen lease</p>");
    const request = rig.request({ mode: "url", body: null, value: rig.origin.url("/stolen") });
    const slowWorker = rig.service({
      leaseMs: 200,
      hooks: {
        beforeFreeze: async () => {
          await sleep(350);
          // A second worker takes the expired lease and completes the request first.
          expectStatus(
            await rig.service({ leaseMs: 5000 }).ingest(rig.session(), request),
            "incorporated",
          );
        },
      },
    });
    const result = await slowWorker.ingest(rig.session(), request);
    expect(result.status).toBe("in_progress");
    expect((await ledger(rig.w, request.idempotency_key))?.state).toBe("committed");
    expect(
      await rig.w.count(`SELECT count(*) AS n FROM operations WHERE operation_id = $1`, [
        request.operation_id,
      ]),
    ).toBe(1);
  });
});

describe("SRC_membership_loss_during_submission", () => {
  /** Removes the principal's membership right before the operation service sees the envelope. */
  const losingMembership = (user: Actor): HumanSubmitter => ({
    submitIngestedAsHuman: async (raw, session) => {
      await rig.w.removeMember(user);
      return rig.ops.submitIngestedAsHuman(raw, session);
    },
  });
  const restore = (user: Actor) =>
    rig.w.owner.query(
      `UPDATE workspace_members SET removed_at = NULL WHERE workspace_id = $1 AND principal_id = $2`,
      [rig.w.workspace, user.id],
    );

  it("is a terminal not_submitted result, keeps the frozen input, and a re-added member resumes it", async () => {
    const user = await rig.w.newHuman();
    rig.origin.page("/lost", "<p>lost</p>");
    const request = rig.request({ mode: "url", body: null, value: rig.origin.url("/lost") });
    const first = await rig
      .service({ submitter: losingMembership(user) })
      .ingest(rig.session(user.id), request);
    expect(first).toEqual({ status: "not_submitted", code: "MEMBERSHIP_LOST" });
    const frozen = await ledger(rig.w, request.idempotency_key);
    expect(frozen?.state).toBe("frozen");
    expect(frozen?.frozen_envelope).not.toBeNull();

    // Retries enforce membership again and never touch the frozen input or the network.
    const commits = await rig.w.commits();
    const submitter = new ScriptedSubmitter(rig.ops);
    expect(await rig.service({ submitter }).ingest(rig.session(user.id), request)).toMatchObject({
      status: "rejected",
      code: "UNAUTHENTICATED",
    });
    expect(submitter.calls).toBe(0);
    expect(await rig.w.commits()).toBe(commits);

    await restore(user);
    expectStatus(
      await rig.service({ submitter }).ingest(rig.session(user.id), request),
      "incorporated",
    );
    expect(rig.origin.count("/lost")).toBe(1);
    expect((await ledger(rig.w, request.idempotency_key))?.state).toBe("committed");
  });

  it("never replays a cached outcome or failure to someone who has lost access", async () => {
    const user = await rig.w.newHuman();
    const done = rig.request({ body: Buffer.from("Replay guard accepted text.") });
    const accepted = expectStatus(
      await rig.service().ingest(rig.session(user.id), done),
      "incorporated",
    );
    expect(accepted.receipt.outcome).toBe("ACCEPTED");
    const failed = rig.request({ mode: "url", body: null, value: rig.origin.url("/missing-page") });
    expectStatus(await rig.service().ingest(rig.session(user.id), failed), "failed");

    await rig.w.removeMember(user);
    for (const request of [done, failed]) {
      const result = await rig.service().ingest(rig.session(user.id), request);
      expect(result).toMatchObject({ status: "rejected", code: "UNAUTHENTICATED" });
      expect(JSON.stringify(result)).not.toContain(accepted.receipt.commit_id);
    }
    await restore(user);
    expectStatus(await rig.service().ingest(rig.session(user.id), done), "incorporated");
  });

  it("keeps membership loss distinct from retryable failures and from other terminal rejections", async () => {
    const member = await rig.w.newHuman();
    const rejected = (request: IngestRequest, code: "UNAUTHENTICATED" | "STRUCTURAL_VIOLATION") =>
      new ScriptedSubmitter(rig.ops, () => ({
        outcome: "REJECTED",
        operation_id: request.operation_id,
        reason_code: code,
        explanation: "scripted",
      }));

    const thrown = rig.request({ body: Buffer.from("Distinct transport failure.") });
    expect(
      await rig
        .service({ submitter: new ScriptedSubmitter(rig.ops, () => "throw") })
        .ingest(rig.session(member.id), thrown),
    ).toMatchObject({ status: "pending_retry" });

    const transient = rig.request({ body: Buffer.from("Distinct serialization failure.") });
    expect(
      await rig
        .service({
          submitter: new ScriptedSubmitter(rig.ops, () => ({
            outcome: "CONFLICTED",
            operation_id: transient.operation_id,
            reason_code: "SERIALIZATION_RETRY_EXHAUSTED",
            current_revisions: [],
          })),
        })
        .ingest(rig.session(member.id), transient),
    ).toMatchObject({ status: "pending_retry" });

    // An UNAUTHENTICATED receipt while the principal is still a member is not membership loss.
    const stillMember = rig.request({ body: Buffer.from("Distinct scripted denial.") });
    expect(
      await rig
        .service({ submitter: rejected(stillMember, "UNAUTHENTICATED") })
        .ingest(rig.session(member.id), stillMember),
    ).toMatchObject({ status: "not_incorporated" });

    const lost = rig.request({ body: Buffer.from("Distinct membership loss.") });
    expect(
      await rig
        .service({ submitter: losingMembership(member) })
        .ingest(rig.session(member.id), lost),
    ).toEqual({ status: "not_submitted", code: "MEMBERSHIP_LOST" });
    expect((await ledger(rig.w, lost.idempotency_key))?.state).toBe("frozen");
    expect((await ledger(rig.w, thrown.idempotency_key))?.state).toBe("frozen");
    expect((await ledger(rig.w, stillMember.idempotency_key))?.state).toBe("committed");
  });
});
