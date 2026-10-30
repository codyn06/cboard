import { newId, type Receipt, type Uuid } from "@cboard/contracts";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { creating, mutating } from "./harness.js";
import { closeRig, expectStatus, makeRig, type Rig, type Row } from "./ingest-helpers.js";

interface SnapshotRow {
  id: Uuid;
  source_id: Uuid;
  content_hash: string;
}

let rig: Rig;
beforeAll(async () => {
  rig = await makeRig();
});
afterAll(async () => {
  await closeRig(rig);
});

interface Add {
  kind?: "url" | "file" | "text";
  value?: string;
  doi?: string | null;
  arxiv?: string | null;
  text: string;
  sourceId?: Uuid;
  expected?: number;
  extraSnapshot?: Record<string, unknown>;
}

async function add(a: Add): Promise<{ receipt: Receipt; sourceId: Uuid; snapshotId: Uuid }> {
  const sourceId = a.sourceId ?? newId();
  const snapshotId = newId();
  const receipt = await rig.w.call(
    rig.w.envelope(
      "AddSource",
      {
        source_id: sourceId,
        snapshot_id: snapshotId,
        ...(a.expected === undefined ? {} : { expected_source_revision: a.expected }),
        source: {
          locator: { kind: a.kind ?? "text", value: a.value ?? `fixture-${sourceId}` },
          identifiers: { doi: a.doi ?? null, arxiv: a.arxiv ?? null },
          rights: "test",
        },
        snapshot: {
          retrieved_at: "2026-10-27T00:00:00Z",
          parser_version: "p1",
          rights: "test",
          media_type: "text/plain",
          text: a.text,
          ...a.extraSnapshot,
        },
      },
      {
        targets: [
          creating(snapshotId, "SourceSnapshot"),
          a.expected === undefined
            ? creating(sourceId, "Source")
            : mutating(sourceId, "Source", a.expected),
        ],
      },
    ),
  );
  return { receipt, sourceId, snapshotId };
}

describe("SRC05_duplicate_and_conflicting_identities", () => {
  it("the same identifier twice yields DUPLICATE_SOURCE with a SourceMatch, not a second source", async () => {
    const first = await add({ text: "dup text one", doi: "10.7777/dup", kind: "text" });
    expect(first.receipt.outcome).toBe("ACCEPTED");
    const second = await add({ text: "other text two", doi: "DOI:10.7777/DUP" });
    expect(second.receipt).toMatchObject({
      outcome: "CONFLICTED",
      reason_code: "DUPLICATE_SOURCE",
      duplicate: {
        source_id: first.sourceId,
        revision: 1,
        matched: ["doi"],
        identical_snapshot_id: null,
      },
    });
    expect(await rig.w.head("Source", second.sourceId).catch(() => null)).toBeNull();
    expect(
      await rig.w.count(`SELECT count(*) AS n FROM source_identities WHERE source_id = $1`, [
        second.sourceId,
      ]),
    ).toBe(0);
  });

  it("identical content in two distinct sources is not merged (no content-hash identity rule)", async () => {
    const body = Buffer.from("identical content, distinct sources");
    const first = rig.request({ body });
    const second = rig.request({ body });
    expectStatus(await rig.service().ingest(rig.session(), first), "incorporated");
    expectStatus(await rig.service().ingest(rig.session(), second), "incorporated");
    expect(first.source_id).not.toBe(second.source_id);
    expect((await rig.w.head("Source", second.source_id)).revision).toBe(1);
  });

  it("SRC05_no_cross_source_snapshot_sharing: identical bytes give each source its own snapshot row", async () => {
    const body = Buffer.from("identical bytes, separate snapshots");
    const first = rig.request({ body });
    const second = rig.request({ body });
    expectStatus(await rig.service().ingest(rig.session(), first), "incorporated");
    expectStatus(await rig.service().ingest(rig.session(), second), "incorporated");
    const rows = await rig.w.owner.query<SnapshotRow>(
      `SELECT id, source_id, content_hash FROM source_snapshots WHERE id = ANY($1::uuid[]) ORDER BY source_id`,
      [[first.snapshot_id, second.snapshot_id]],
    );
    expect(rows.rows).toHaveLength(2);
    expect(new Set(rows.rows.map((r) => r.id)).size).toBe(2);
    expect(new Set(rows.rows.map((r) => r.source_id)).size).toBe(2);
    expect(rows.rows[0]?.content_hash).toBe(rows.rows[1]?.content_hash);
  });

  it("a URL and an identifier owned by different sources is a rejected IDENTITY_CONFLICT", async () => {
    const a = await add({ text: "conflict a", doi: "10.7777/conflict-a" });
    const b = await add({ text: "conflict b", kind: "url", value: "https://b.example/paper" });
    const c = await add({
      text: "conflict c",
      kind: "url",
      value: "https://B.example:443/paper",
      doi: "10.7777/conflict-a",
    });
    expect(c.receipt).toMatchObject({ outcome: "REJECTED", reason_code: "IDENTITY_CONFLICT" });
    if (c.receipt.outcome !== "REJECTED") throw new Error("unreachable");
    const owners = (c.receipt.identity_conflicts ?? []).map((m) => m.source_id).sort();
    expect(owners).toEqual([a.sourceId, b.sourceId].sort());
    expect(c.receipt.identity_conflicts?.find((m) => m.source_id === b.sourceId)?.matched).toEqual([
      "url",
    ]);
  });

  it("the duplicate receipt is cached under its key and replays unchanged", async () => {
    rig.origin.page("/replay", "<p>replay base</p>");
    const url = rig.origin.url("/replay");
    expectStatus(
      await rig
        .service()
        .ingest(rig.session(), rig.request({ mode: "url", body: null, value: url })),
      "incorporated",
    );
    const request = rig.request({ mode: "url", body: null, value: url });
    const first = expectStatus(
      await rig.service().ingest(rig.session(), request),
      "not_incorporated",
    );
    expect(first.matches).toHaveLength(1);
    expect(first.matches[0]?.matched).toEqual(["url"]);
    const again = expectStatus(
      await rig.service().ingest(rig.session(), request),
      "not_incorporated",
    );
    expect(again.receipt).toEqual(first.receipt);
  });

  it("a new snapshot of an existing source is explicit and keeps the old snapshot", async () => {
    const first = await add({ text: "version one", doi: "10.7777/versions" });
    const changed = await add({
      text: "version two",
      sourceId: first.sourceId,
      expected: 1,
      doi: "10.7777/versions",
    });
    expect(changed.receipt.outcome).toBe("ACCEPTED");
    expect((await rig.w.head("Source", first.sourceId)).revision).toBe(2);
    expect((await rig.w.head("Source", first.sourceId)).content["latest_snapshot_id"]).toBe(
      changed.snapshotId,
    );
    const snaps = await rig.w.owner.query<Row>(
      `SELECT id, text FROM source_snapshots WHERE source_id = $1 ORDER BY text`,
      [first.sourceId],
    );
    expect(snaps.rows.map((r) => r.text)).toEqual(["version one", "version two"]);
  });

  it("a new snapshot cannot claim an identity another source owns", async () => {
    const mine = await add({ text: "mine text", doi: "10.7777/mine" });
    const theirs = await add({ text: "theirs text", doi: "10.7777/theirs" });
    const stolen = await add({
      text: "mine text revised",
      sourceId: mine.sourceId,
      expected: 1,
      doi: "10.7777/theirs",
    });
    expect(stolen.receipt).toMatchObject({ outcome: "REJECTED", reason_code: "IDENTITY_CONFLICT" });
    if (stolen.receipt.outcome !== "REJECTED") throw new Error("unreachable");
    expect(stolen.receipt.identity_conflicts?.map((m) => m.source_id)).toEqual([theirs.sourceId]);
  });

  it("explicit new snapshot through the ingestion service", async () => {
    rig.origin.page("/versioned", "<p>edition one</p>");
    const first = rig.request({ mode: "url", body: null, value: rig.origin.url("/versioned") });
    expectStatus(await rig.service().ingest(rig.session(), first), "incorporated");

    rig.origin.page("/versioned", "<p>edition two</p>");
    const silent = rig.request({ mode: "url", body: null, value: rig.origin.url("/versioned") });
    const dup = expectStatus(await rig.service().ingest(rig.session(), silent), "not_incorporated");
    expect(dup.matches[0]).toMatchObject({ source_id: first.source_id, matched: ["url"] });

    const next = rig.request({
      mode: "url",
      body: null,
      value: rig.origin.url("/versioned"),
      source_id: first.source_id,
      expected_source_revision: 1,
    });
    expectStatus(await rig.service().ingest(rig.session(), next), "incorporated");
    expect((await rig.w.head("Source", first.source_id)).revision).toBe(2);

    const unchanged = rig.request({
      mode: "url",
      body: null,
      value: rig.origin.url("/versioned"),
      source_id: first.source_id,
      expected_source_revision: 2,
    });
    expectStatus(await rig.service().ingest(rig.session(), unchanged), "incorporated");
    expect((await rig.w.head("Source", first.source_id)).revision).toBe(3);
    // SRC-05: an explicit refresh with a new key appends a new immutable snapshot even when the
    // bytes are unchanged; the earlier snapshot rows are never touched.
    const snaps = await rig.w.owner.query<SnapshotRow>(
      `SELECT id, content_hash, text FROM source_snapshots WHERE source_id = $1 ORDER BY id`,
      [first.source_id],
    );
    expect(snaps.rows).toHaveLength(3);
    expect(new Set(snaps.rows.map((r) => r.id)).size).toBe(3);
    expect(snaps.rows.find((r) => r.id === unchanged.snapshot_id)?.content_hash).toBe(
      snaps.rows.find((r) => r.id === next.snapshot_id)?.content_hash,
    );
  });

  it("concurrent adds of the same identifier produce exactly one source", async () => {
    const results = await Promise.all(
      Array.from({ length: 4 }, (_, i) =>
        add({ text: `race body ${String(i)}`, doi: "10.7777/race" }),
      ),
    );
    const accepted = results.filter((r) => r.receipt.outcome === "ACCEPTED");
    expect(accepted).toHaveLength(1);
    for (const r of results.filter((x) => x.receipt.outcome !== "ACCEPTED")) {
      expect(r.receipt.outcome).toBe("CONFLICTED");
    }
    expect(
      await rig.w.count(
        `SELECT count(*) AS n FROM source_identities WHERE workspace_id = $1 AND value = $2`,
        [rig.w.workspace, "10.7777/race"],
      ),
    ).toBe(1);
  });

  it("concurrent adds of the same URL produce exactly one source", async () => {
    rig.origin.page("/race-url", "<p>racing url</p>");
    const value = rig.origin.url("/race-url");
    const results = await Promise.all(
      Array.from({ length: 4 }, () =>
        rig.service().ingest(rig.session(), rig.request({ mode: "url", body: null, value })),
      ),
    );
    expect(results.filter((r) => r.status === "incorporated")).toHaveLength(1);
    expect(results.filter((r) => r.status === "not_incorporated")).toHaveLength(3);
  });

  it("the owner of an identity cannot be bypassed by a direct operation with another locator kind", async () => {
    await add({ text: "owner", kind: "url", value: "https://Owned.example:443/p" });
    const direct = await add({
      text: "owner again",
      kind: "url",
      value: "https://owned.example/p",
    });
    expect(direct.receipt).toMatchObject({
      outcome: "CONFLICTED",
      reason_code: "DUPLICATE_SOURCE",
    });
  });
});

describe("SRC02_immutable_snapshots_and_anchored_excerpts", () => {
  it("snapshots cannot be changed or deleted, even by the runtime role", async () => {
    const { snapshotId } = await add({ text: "immutable snapshot text" });
    const pool = rig.w.runtimePool;
    await expect(
      pool.query(`UPDATE source_snapshots SET text = 'x' WHERE id = $1`, [snapshotId]),
    ).rejects.toThrow();
    await expect(
      pool.query(`DELETE FROM source_snapshots WHERE id = $1`, [snapshotId]),
    ).rejects.toThrow();
    await expect(
      pool.query(`UPDATE source_identities SET source_id = $2 WHERE source_id <> $2`, [
        snapshotId,
        snapshotId,
      ]),
    ).rejects.toThrow();
  });

  it("excerpts anchor to exactly one occurrence and never to a nearest candidate", async () => {
    const { snapshotId } = await add({ text: "Rates rose 5% in 2020. Rates fell 5% in 2021." });
    const unique = rig.w.excerptEnvelope(snapshotId, "rose 5%");
    await rig.w.ok(unique.envelope);
    const row = await rig.w.head("Excerpt", unique.excerptId);
    expect(row.content).toMatchObject({
      anchor_state: "resolved",
      start_offset: 6,
      end_offset: 13,
    });
    const ambiguous = rig.w.excerptEnvelope(snapshotId, "5%");
    await rig.w.ok(ambiguous.envelope);
    expect((await rig.w.head("Excerpt", ambiguous.excerptId)).content).toMatchObject({
      anchor_state: "unresolved",
      start_offset: null,
    });
    const disambiguated = rig.w.excerptEnvelope(snapshotId, "5%", { suffix: " in 2021." });
    await rig.w.ok(disambiguated.envelope);
    const content = (await rig.w.head("Excerpt", disambiguated.excerptId)).content;
    expect(content).toMatchObject({ anchor_state: "resolved" });
    const text = "Rates rose 5% in 2020. Rates fell 5% in 2021.";
    expect(text.slice(content["start_offset"] as number, content["end_offset"] as number)).toBe(
      "5%",
    );
    expect(content["start_offset"]).toBe(text.lastIndexOf("5%"));
  });

  it("excerpt offsets index the ingested HTML text, not the markup", async () => {
    const request = rig.request({
      mode: "upload",
      filename: "a.html",
      media_type: "text/html",
      body: Buffer.from("<h1>Head</h1><p>The <b>quick</b> brown fox.</p>"),
    });
    expectStatus(await rig.service().ingest(rig.session(), request), "incorporated");
    const excerpt = rig.w.excerptEnvelope(request.snapshot_id, "quick brown");
    await rig.w.ok(excerpt.envelope);
    const content = (await rig.w.head("Excerpt", excerpt.excerptId)).content;
    const text = (
      (
        await rig.w.owner.query<Row>(`SELECT text FROM source_snapshots WHERE id = $1`, [
          request.snapshot_id,
        ])
      ).rows[0] as Row
    ).text;
    expect(text.slice(content["start_offset"] as number, content["end_offset"] as number)).toBe(
      "quick brown",
    );
  });
});
