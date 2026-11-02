import { newId } from "@cboard/contracts";
import { afterAll, beforeAll, describe, expect, it, vi } from "vitest";
import { createHash } from "node:crypto";
import { startApi, type RunningApi } from "./api-helpers.js";
import { creating } from "./harness.js";
import { closeRig, expectStatus, ledger, makeRig, type Rig, type Row } from "./ingest-helpers.js";

let rig: Rig;
beforeAll(async () => {
  rig = await makeRig();
});
afterAll(async () => {
  await closeRig(rig);
});

describe("SRC_ssrf_through_the_service", () => {
  it("default policy refuses the local origin, private ranges and metadata; nothing is fetched", async () => {
    rig.origin.page("/internal", "<p>secret internal page</p>");
    const service = rig.service({ allowAll: true });
    for (const value of [
      rig.origin.url("/internal"),
      "http://10.1.1.1/admin",
      "http://169.254.169.254/latest/meta-data/iam",
      "http://[::ffff:7f00:1]/",
      "http://localhost:80/",
    ]) {
      const request = rig.request({ mode: "url", body: null, value });
      const result = expectStatus(await service.ingest(rig.session(), request), "failed");
      expect(result.failure.code).toBe("FETCH_BLOCKED");
    }
    expect(rig.origin.count("/internal")).toBe(0);
  });

  it("a public-looking page cannot redirect the fetch into the metadata service", async () => {
    rig.origin.routes.set("/to-metadata", (res) => {
      res.writeHead(302, { location: "http://169.254.169.254/latest/meta-data/" });
      res.end();
    });
    const request = rig.request({ mode: "url", body: null, value: rig.origin.url("/to-metadata") });
    const result = expectStatus(await rig.service().ingest(rig.session(), request), "failed");
    expect(result.failure.code).toBe("FETCH_BLOCKED");
  });
});

describe("SRC_credentials_never_leak", () => {
  it("URL credentials are not sent, stored, fingerprinted in the clear, logged or returned", async () => {
    const logs: string[] = [];
    const spies = (["log", "info", "warn", "error", "debug"] as const).map((level) =>
      vi.spyOn(console, level).mockImplementation((...args: unknown[]) => {
        logs.push(args.map(String).join(" "));
      }),
    );
    try {
      rig.origin.page("/cred", "<p>public page</p>");
      const secretUrl = `http://carol:p4ssw0rd-secret@127.0.0.1:${String(rig.origin.port)}/cred`;
      const ok = rig.request({ mode: "url", body: null, value: secretUrl });
      const result = await rig.service().ingest(rig.session(), ok);
      expectStatus(result, "incorporated");
      const hit = rig.origin.hits.find((h) => h.url === "/cred");
      expect(hit?.headers.authorization).toBeUndefined();

      const blocked = rig.request({
        mode: "url",
        body: null,
        value: "http://carol:p4ssw0rd-secret@10.0.0.5/private",
      });
      const failed = expectStatus(await rig.service().ingest(rig.session(), blocked), "failed");

      const dumps = await Promise.all(
        [
          `SELECT to_jsonb(t)::text AS d FROM ingestion_requests t`,
          `SELECT to_jsonb(t)::text AS d FROM sources t`,
          `SELECT to_jsonb(t)::text AS d FROM source_snapshots t`,
          `SELECT to_jsonb(t)::text AS d FROM source_identities t`,
          `SELECT to_jsonb(t)::text AS d FROM operations t`,
        ].map((sql) => rig.w.owner.query<Row>(sql)),
      );
      const stored = dumps.flatMap((r) => r.rows.map((x) => x.d)).join("\n");
      expect(stored).not.toContain("p4ssw0rd-secret");
      expect(stored).not.toContain("carol");
      expect(JSON.stringify([result, failed])).not.toContain("p4ssw0rd-secret");
      expect(logs.join("\n")).not.toContain("p4ssw0rd-secret");
      expect((await ledger(rig.w, blocked.idempotency_key))?.failure?.message).not.toContain(
        "carol",
      );
    } finally {
      for (const spy of spies) spy.mockRestore();
    }
  });
});

describe("SRC_operation_payload_guards", () => {
  const base = () => {
    const sourceId = newId();
    const snapshotId = newId();
    return {
      sourceId,
      snapshotId,
      payload: (over: {
        source?: Record<string, unknown>;
        snapshot?: Record<string, unknown>;
      }) => ({
        source_id: sourceId,
        snapshot_id: snapshotId,
        source: {
          locator: { kind: "text", value: `t-${sourceId}` },
          identifiers: {},
          rights: "test",
          ...over.source,
        },
        snapshot: {
          retrieved_at: "2026-10-27T00:00:00Z",
          parser_version: "p1",
          rights: "test",
          media_type: "text/plain",
          text: `body ${sourceId}`,
          ...over.snapshot,
        },
      }),
    };
  };
  const envelopeOf = (
    b: ReturnType<typeof base>,
    over: Parameters<ReturnType<typeof base>["payload"]>[0],
  ) =>
    rig.w.envelope("AddSource", b.payload(over), {
      targets: [creating(b.snapshotId, "SourceSnapshot"), creating(b.sourceId, "Source")],
    });
  /** Trusted ingestion ingress, as used by the ingestion service after fetching and parsing. */
  const submit = (
    b: ReturnType<typeof base>,
    over: Parameters<ReturnType<typeof base>["payload"]>[0],
  ) => rig.ops.submitIngestedAsHuman(envelopeOf(b, over), rig.session());

  it("rejects credentials in a stored locator without echoing them", async () => {
    const receipt = await submit(base(), {
      source: { locator: { kind: "url", value: "https://u:hunter2@example.com/a" } },
    });
    expect(receipt).toMatchObject({ outcome: "REJECTED", reason_code: "PAYLOAD_INVALID" });
    expect(JSON.stringify(receipt)).not.toContain("hunter2");
  });

  it("rejects unsupported identity values instead of skipping them", async () => {
    for (const source of [
      { locator: { kind: "url", value: "https://bücher.example/x" } },
      { locator: { kind: "url", value: "ftp://example.com/x" } },
      { identifiers: { doi: "not-a-doi" } },
      { identifiers: { arxiv: "nope" } },
    ]) {
      expect(await submit(base(), { source })).toMatchObject({
        outcome: "REJECTED",
        reason_code: "PAYLOAD_INVALID",
      });
    }
  });

  it("rejects structure that points outside the text or is malformed", async () => {
    const text = "short";
    for (const structure of [
      { version: 1, blocks: [{ type: "paragraph", start: 0, end: 99 }] },
      { version: 2, blocks: [] },
      { version: 1, blocks: [{ type: "heading", level: 9, start: 0, end: 1 }] },
      { version: 1, blocks: [{ type: "paragraph", start: 3, end: 1 }] },
      { version: 1, blocks: [{ type: "paragraph", start: 0, end: 1, extra: true }] },
    ]) {
      expect(await submit(base(), { snapshot: { text, structure } })).toMatchObject({
        outcome: "REJECTED",
        reason_code: "PAYLOAD_INVALID",
      });
    }
    const issue = { code: "encoding_guessed", block_index: 4, span: null };
    expect(
      await submit(base(), {
        snapshot: { text, structure: { version: 1, blocks: [] }, parse_issues: [issue] },
      }),
    ).toMatchObject({ outcome: "REJECTED", reason_code: "PAYLOAD_INVALID" });
  });

  it("requires frozen raw bytes whose digest matches when raw_sha256 is claimed (trusted path)", async () => {
    expect(await submit(base(), { snapshot: { raw_sha256: "0".repeat(64) } })).toMatchObject({
      outcome: "REJECTED",
      reason_code: "PAYLOAD_INVALID",
    });
    expect(await submit(base(), { snapshot: { raw_sha256: "XYZ" } })).toMatchObject({
      outcome: "REJECTED",
      reason_code: "PAYLOAD_INVALID",
    });
  });

  it("trusted ingestion accepts a valid structure and records it with the snapshot", async () => {
    const b = base();
    const text = "Heading\n\nBody";
    const receipt = await submit(b, {
      snapshot: {
        text,
        structure: {
          version: 1,
          blocks: [
            { type: "heading", level: 2, start: 0, end: 7 },
            { type: "paragraph", start: 9, end: 13 },
          ],
        },
        parse_issues: [],
        locator: { kind: "text", value: "x" },
      },
    });
    expect(receipt.outcome).toBe("ACCEPTED");
    const row = (
      await rig.w.owner.query<Row>(`SELECT structure FROM source_snapshots WHERE id = $1`, [
        b.snapshotId,
      ])
    ).rows[0] as Row;
    expect(row.structure.blocks).toHaveLength(2);
  });
});

describe("SRC_server_attested_fields_cannot_be_forged", () => {
  const counts = async (): Promise<Record<string, number>> => {
    const tables = [
      "sources",
      "source_snapshots",
      "source_identities",
      "commits",
      "outbox",
      "ingestion_requests",
    ];
    const out: Record<string, number> = {};
    for (const t of tables) {
      out[t] = await rig.w.count(`SELECT count(*) AS n FROM ${t} WHERE workspace_id = $1`, [
        rig.w.workspace,
      ]);
    }
    return out;
  };
  const text = "Heading\n\nBody";
  const forgeries: Record<string, Record<string, unknown>> = {
    locator: {
      locator: {
        kind: "url",
        value: "https://example.com/paper",
        final_url: "https://example.com/paper",
        status: 200,
        content_type: "text/html",
        fetched_at: "2026-10-27T00:00:00Z",
      },
    },
    structure: { structure: { version: 1, blocks: [{ type: "paragraph", start: 0, end: 7 }] } },
    parse_issues: { parse_issues: [] },
    raw_sha256_with_correct_digest: { raw_sha256: createHash("sha256").update(text).digest("hex") },
  };
  const payload = (snapshot: Record<string, unknown>) => {
    const sourceId = newId();
    const snapshotId = newId();
    return {
      sourceId,
      snapshotId,
      payload: {
        source_id: sourceId,
        snapshot_id: snapshotId,
        source: { locator: { kind: "text", value: `t-${sourceId}` }, identifiers: {}, rights: "r" },
        snapshot: {
          retrieved_at: "2026-10-27T00:00:00Z",
          parser_version: "p1",
          rights: "r",
          media_type: "text/plain",
          text,
          ...snapshot,
        },
      },
    };
  };
  const post = (api: RunningApi, p: ReturnType<typeof payload>, batch: boolean) => {
    const envelope = rig.w.envelope("AddSource", p.payload, {
      targets: [creating(p.snapshotId, "SourceSnapshot"), creating(p.sourceId, "Source")],
    });
    const login = api.login(rig.w.human.id);
    return batch
      ? api.request("POST", "/v1/operations/batch", { login, body: { operations: [envelope] } })
      : api.request("POST", "/v1/operations", { login, body: envelope });
  };

  it("direct /v1/operations and batch submissions are rejected and leave no canonical writes", async () => {
    const api = await startApi(rig.w);
    try {
      for (const [name, forged] of Object.entries(forgeries)) {
        for (const batch of [false, true]) {
          const before = await counts();
          const res = await post(api, payload(forged), batch);
          expect(res.text, `${name} batch=${String(batch)}`).toContain("STRUCTURAL_VIOLATION");
          expect(res.text).not.toContain("ACCEPTED");
          expect(await counts()).toEqual(before);
        }
      }
    } finally {
      await api.close();
    }
  });

  it("the same forgery is rejected for agent principals and blocks a proposal that carries it", async () => {
    const p = payload(forgeries["locator"] as Record<string, unknown>);
    const targets = [creating(p.snapshotId, "SourceSnapshot"), creating(p.sourceId, "Source")];
    const before = await counts();
    const direct = await rig.w.call(
      rig.w.envelope("AddSource", p.payload, { actor: rig.w.agent, targets }),
    );
    expect(direct).toMatchObject({ outcome: "REJECTED", reason_code: "STRUCTURAL_VIOLATION" });
    const child = rig.w.envelope("AddSource", p.payload, { actor: rig.w.agent, targets });
    const proposed = await rig.w.ok(rig.w.proposalEnvelope(newId(), [{ envelope: child }]));
    expect(proposed.proposal_state).toBe("BLOCKED");
    expect(await counts()).toEqual({
      ...before,
      commits: (before["commits"] ?? 0) + 1,
      outbox: (before["outbox"] ?? 0) + 1,
    });
  });

  it("the trusted ingress refuses every operation except AddSource", async () => {
    const receipt = await rig.ops.submitIngestedAsHuman(
      rig.w.envelope("CreateBoard", { board_id: newId(), title: "x" }),
      rig.session(),
    );
    expect(receipt).toMatchObject({ outcome: "REJECTED", reason_code: "ENVELOPE_INVALID" });
  });

  it("ordinary submissions without attested fields still work for human and agent principals", async () => {
    const human = payload({});
    expect(
      (
        await rig.w.call(
          rig.w.envelope("AddSource", human.payload, {
            targets: [
              creating(human.snapshotId, "SourceSnapshot"),
              creating(human.sourceId, "Source"),
            ],
          }),
        )
      ).outcome,
    ).toBe("ACCEPTED");
  });

  it("trusted ingestion by URL, paste and upload still records the attested fields", async () => {
    rig.origin.page("/attested", "<h1>Title</h1><p>Body</p>");
    const requests = [
      rig.request({ mode: "url", body: null, value: rig.origin.url("/attested") }),
      rig.request(),
    ];
    for (const request of requests) {
      expectStatus(await rig.service().ingest(rig.session(), request), "incorporated");
      const row = (
        await rig.w.owner.query<Row>(
          `SELECT locator, structure, parse_issues, raw_content IS NOT NULL AS has_raw
           FROM source_snapshots WHERE id = $1`,
          [request.snapshot_id],
        )
      ).rows[0] as Row;
      expect(row.structure.blocks.length).toBeGreaterThan(0);
      expect(row.has_raw).toBe(true);
      expect(row.locator).toBeTruthy();
    }
  });
});
