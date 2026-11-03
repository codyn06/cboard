import { expect, test, type BrowserContext, type Page } from "@playwright/test";
import { WEB_PORT, startWebStack, webServerEnv, type Member, type WebStack } from "./web-server.js";

/**
 * The human evidence loop in a real browser against the real API and a disposable PostgreSQL
 * database (see web-server.ts for exactly what is synthetic). Needs the CBOARD_PG_* variables
 * from `npm run test:browser:isolated -- --project=web`; without them the run fails, never skips.
 */
test.use({ baseURL: `http://127.0.0.1:${String(WEB_PORT)}` });

let stack: WebStack;

test.beforeAll(async () => {
  stack = await startWebStack(webServerEnv());
});
test.afterAll(async () => {
  await stack.close();
});

async function signIn(page: Page, member: Member): Promise<void> {
  await page.goto("/legacy");
  await page.getByLabel("Principal id").fill(member.principalId);
  await page.getByLabel("Dev mint token").fill(stack.mintToken);
  await page.getByRole("button", { name: "Sign in" }).click();
  await expect(page.getByTestId("whoami")).toContainText(member.principalId);
}

/** Selects `needle` inside the rendered snapshot text, as a user drag-selection would. */
async function selectInSnapshot(page: Page, needle: string): Promise<void> {
  await page.getByTestId("snapshot-text").evaluate((root, quote) => {
    const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
    const nodes: Text[] = [];
    for (let n = walker.nextNode(); n; n = walker.nextNode()) nodes.push(n as Text);
    const full = nodes.map((n) => n.data).join("");
    const from = full.indexOf(quote);
    if (from < 0) throw new Error(`"${quote}" is not in the snapshot text`);
    const locate = (offset: number): [Text, number] => {
      let seen = 0;
      for (const node of nodes) {
        if (offset <= seen + node.data.length) return [node, offset - seen];
        seen += node.data.length;
      }
      throw new Error("offset outside text");
    };
    const [startNode, startOffset] = locate(from);
    const [endNode, endOffset] = locate(from + quote.length);
    const range = document.createRange();
    range.setStart(startNode, startOffset);
    range.setEnd(endNode, endOffset);
    const selection = window.getSelection();
    selection?.removeAllRanges();
    selection?.addRange(range);
  }, needle);
}

async function ingestPaste(page: Page, text: string): Promise<void> {
  await page.getByRole("button", { name: "paste", exact: true }).click();
  await page.getByLabel("Pasted text").fill(text);
  await page.getByRole("button", { name: "Ingest source" }).click();
}

test.describe.serial("web evidence loop", () => {
  test("journey: ingest, snapshot, excerpt, claim, relationship, review, reword, reassess", async ({
    page,
  }) => {
    await signIn(page, stack.a);
    await expect(page.getByTestId("workspace-select")).toHaveValue(stack.a.workspaceId);
    await expect(page.getByTestId("workspace-select").locator("option")).toHaveCount(1);

    // Ingest a real HTML source through the adapter (fetched from the local fixture).
    await page.getByRole("button", { name: "url", exact: true }).click();
    await page.getByLabel("URL").fill(stack.fixtureUrl);
    await page.getByRole("button", { name: "Ingest source" }).click();
    await expect(page.getByTestId("ingest-status")).toHaveAttribute("data-kind", "incorporated");

    // The immutable snapshot: text, structure, snapshot id and source revision are visible.
    await expect(page.getByTestId("snapshot-text")).toContainText(
      "Aspirin reduced fever in 62% of patients.",
    );
    await expect(page.getByTestId("snapshot-revision")).toContainText("1");
    await expect(page.getByTestId("source-revision")).toContainText("r1");
    await expect(page.getByTestId("structure-blocks")).toContainText("heading h1");
    await expect(page.getByTestId("structure-blocks")).toContainText("paragraph");
    await expect(page.getByTestId("snapshot-id")).not.toBeEmpty();

    // Anchored excerpt from a selection; the server resolves the offsets.
    await selectInSnapshot(page, "reduced fever in 62%");
    await expect(page.getByRole("button", { name: "Create excerpt from selection" })).toBeEnabled();
    await page.getByRole("button", { name: "Create excerpt from selection" }).click();
    const excerpt = page.getByTestId("excerpt-list").locator("li").first();
    await expect(excerpt).toContainText("reduced fever in 62%");
    await expect(excerpt).toHaveAttribute("data-anchor-state", "resolved");
    // INV-4: a number in an anchored excerpt is "reported".
    await expect(excerpt).toContainText("62%: reported (anchored excerpt)");

    // Claim, then an explicit evidence relationship bound to claim revision 1.
    await page.getByLabel("New claim").fill("Aspirin lowers fever in most patients");
    await page.getByRole("button", { name: "Create claim" }).click();
    await expect(page.getByTestId("claim-revision")).toContainText("revision 1");
    await page
      .getByRole("textbox", { name: "Explanation" })
      .fill("62% of patients had lower fever");
    await page.getByRole("button", { name: "Create evidence relationship" }).click();
    const relationship = page.getByTestId("relationship");
    await expect(relationship).toContainText("bound to claim revision 1");
    // INV-30: structurally valid is not verified, and nothing claims verification.
    await expect(page.getByTestId("structure-status")).toContainText(
      "Structure valid, not verified",
    );
    await expect(page.getByTestId("review-status")).toContainText("Unreviewed by a human");
    await expect(page.getByTestId("reassessment-flag")).toHaveAttribute("data-state", "current");

    // Human review (RecordReview), bound to claim revision 1.
    await page.getByRole("button", { name: "Record my review" }).click();
    await expect(page.getByTestId("review-status")).toContainText("Reviewed by a human");
    await expect(page.getByTestId("review-bindings")).toContainText("bound to claim revision 1");
    await expect(page.getByTestId("review-bindings")).toContainText(
      "Current review of relationship revision 2",
    );

    // Reword: needs_reassessment is prominent and separate from the review status.
    await page.getByRole("textbox", { name: "Reworded claim text" }).fill("Aspirin lowers fever");
    await page.getByRole("button", { name: "Revise claim" }).click();
    await expect(page.getByTestId("claim-revision")).toContainText("revision 2");
    const flag = page.getByTestId("reassessment-flag");
    await expect(flag).toHaveAttribute("data-state", "needs_reassessment");
    await expect(flag).toContainText("NEEDS REASSESSMENT");
    // (a) The summary no longer says "Reviewed by a human": the review is HISTORICAL.
    const summary = page.getByTestId("review-status");
    await expect(summary).toHaveAttribute("data-historical", "true");
    await expect(summary).toContainText("Reviewed at earlier revision 1");
    await expect(summary).toContainText("not reviewed at current revision 3; needs new review");
    await expect(summary).not.toContainText("Reviewed by a human");
    // The old review stays bound to its ORIGINAL revision and never claims to cover the new one.
    await expect(page.getByTestId("review-bindings")).toContainText("bound to claim revision 1");
    await expect(page.getByTestId("review-bindings")).toContainText(
      "HISTORICAL: not a review of the current relationship revision 3 or of claim revision 2",
    );

    // Recording another review does not clear the flag.
    await page.getByRole("button", { name: "Record my review" }).click();
    const rows = page.getByTestId("review-bindings").locator("li");
    await expect(rows).toHaveCount(2);
    await expect(flag).toHaveAttribute("data-state", "needs_reassessment");
    // Only the review that produced the head is current; the first one stays historical.
    await expect(rows.first()).toHaveAttribute("data-review-current", "false");
    await expect(rows.last()).toHaveAttribute("data-review-current", "true");
    // The review was made while flagged: it names claim revision 1, not the current revision 2.
    await expect(summary).not.toContainText("Reviewed by a human");
    await expect(summary).toContainText(
      "against claim revision 1, not the current claim revision 2",
    );

    // Explicit reassessment against the current revision clears it.
    await page.getByRole("button", { name: "Reassess against current revision" }).click();
    await expect(page.getByTestId("assessment-outcome")).toHaveAttribute(
      "data-kind",
      "assessed_current",
    );
    await expect(flag).toHaveAttribute("data-state", "current");
    await expect(flag).toContainText("bound to claim revision 2");
    // The assessment did not create a review or touch the old one.
    // The assessment is not a review: both reviews are now historical, and so is the summary.
    await expect(rows.first()).toContainText("HISTORICAL: not a review of the current");
    await expect(rows.last()).toContainText("HISTORICAL: not a review of the current");
    await expect(summary).toHaveAttribute("data-historical", "true");
    await expect(summary).not.toContainText("Reviewed by a human");
    await expect(summary).toContainText("needs new review");

    // Two more rewords (head 4, bound 2), then an assessment against the OLDER revision 3 (newer
    // than the bound one) is historical: not cleared.
    for (const [text, revision] of [
      ["Aspirin lowers fever fast", 3],
      ["Aspirin lowers fever very fast", 4],
    ] as const) {
      await page.getByRole("textbox", { name: "Reworded claim text" }).fill(text);
      await page.getByRole("button", { name: "Revise claim" }).click();
      await expect(page.getByTestId("claim-revision")).toContainText(
        `revision ${String(revision)}`,
      );
    }
    await expect(flag).toHaveAttribute("data-state", "needs_reassessment");
    await page.getByRole("combobox").filter({ hasText: "4 (current)" }).selectOption("3");
    const reviewsBefore = await stack.count(stack.a.workspaceId, "reviews");
    await page.getByRole("button", { name: /Record assessment against older revision 3/ }).click();
    // (b) Historical assessment: recorded against revision 2 as a new relationship revision, the
    // reassessment flag stays, and nothing claims current support or a review.
    const outcome = page.getByTestId("assessment-outcome");
    await expect(outcome).toHaveAttribute("data-kind", "assessed_historical");
    await expect(outcome).toContainText("recorded against claim revision 3");
    await expect(outcome).toContainText("does not establish current support and is not a review");
    await expect(flag).toHaveAttribute("data-state", "needs_reassessment");
    await expect(flag).toContainText("recorded an assessment against claim revision 3");
    await expect(flag).toContainText("does not establish current support");
    await expect(flag).toContainText("Assessing the current revision is still required");
    await expect(summary).toHaveAttribute("data-historical", "true");
    expect(await stack.count(stack.a.workspaceId, "reviews")).toBe(reviewsBefore);
    const historicalRow = await stack.head(
      stack.a.workspaceId,
      "evidence_relationships",
      await relationshipId(page),
    );
    expect(historicalRow).toMatchObject({
      assessment_state: "needs_reassessment",
      claim_revision: 3,
      review_status: "reviewed",
    });
    await page.getByRole("button", { name: "Reassess against current revision" }).click();
    await expect(page.getByTestId("assessment-outcome")).toHaveAttribute(
      "data-kind",
      "assessed_current",
    );
    await expect(flag).toHaveAttribute("data-state", "current");
    await expect(flag).toContainText("bound to claim revision 4");

    // The stored records agree with what the page showed (trusted owner read).
    const relRow = await stack.head(
      stack.a.workspaceId,
      "evidence_relationships",
      await relationshipId(page),
    );
    expect(relRow).toMatchObject({
      assessment_state: "current",
      review_status: "reviewed",
      claim_revision: 4,
    });
    expect(await stack.count(stack.a.workspaceId, "reviews")).toBe(2);
    expect(await stack.count(stack.a.workspaceId, "claim_revisions")).toBe(4);
  });

  test("isolation: a second authenticated user sees none of the first user's data", async ({
    browser,
  }) => {
    const context: BrowserContext = await browser.newContext();
    const page = await context.newPage();
    await signIn(page, stack.b);
    await expect(page.getByTestId("workspace-select")).toHaveValue(stack.b.workspaceId);
    await expect(page.getByTestId("workspace-select").locator("option")).toHaveCount(1);
    await expect(page.getByTestId("snapshot-list").locator("li")).toHaveCount(0);
    await expect(page.getByTestId("claim")).toHaveCount(0);
    const html = await page.content();
    for (const secret of ["Aspirin", "62%", stack.a.workspaceId]) {
      expect(html).not.toContain(secret);
    }

    // Direct requests with B's real session against A's workspace: no disclosure.
    const probes = await page.evaluate(async (workspace: string) => {
      const session = (await (await fetch("/v1/session")).json()) as { csrf_token: string };
      const out: Record<string, { status: number; body: string }> = {};
      for (const slug of ["claims", "snapshots", "excerpts", "relationships", "reviews"]) {
        const r = await fetch(`/v1/workspaces/${workspace}/${slug}`);
        out[slug] = { status: r.status, body: await r.text() };
      }
      const op = await fetch("/v1/operations", {
        method: "POST",
        headers: { "content-type": "application/json", "x-cboard-csrf": session.csrf_token },
        body: JSON.stringify({ workspace_id: workspace }),
      });
      out["operation"] = { status: op.status, body: await op.text() };
      return out;
    }, stack.a.workspaceId);
    for (const [name, result] of Object.entries(probes)) {
      expect(result.status, name).toBe(403);
      expect(result.body, name).not.toContain("Aspirin");
    }
    await context.close();
  });

  test("ingest retries (paste, route-mocked failures): the same request ids and key are resent; outcomes stay distinct", async ({
    page,
  }) => {
    await signIn(page, stack.a);
    const sources = await stack.count(stack.a.workspaceId, "sources");
    const bodies: string[] = [];
    let attempt = 0;
    await page.route("**/v1/workspaces/*/ingest/paste", async (route) => {
      attempt++;
      bodies.push(route.request().postData() ?? "");
      if (attempt === 1) {
        await route.abort("internetdisconnected");
      } else if (attempt === 2) {
        // Route-mocked response: the real pending_retry mapping is covered by the API integration suite.
        await route.fulfill({
          status: 503,
          contentType: "application/json",
          body: JSON.stringify({ status: "pending_retry", retryable: true }),
        });
      } else if (attempt === 3) {
        // Route-mocked response, as above, for a lost membership.
        await route.fulfill({
          status: 403,
          contentType: "application/json",
          body: JSON.stringify({
            status: "not_submitted",
            code: "UNAUTHENTICATED",
            retryable: false,
          }),
        });
      } else {
        await route.continue();
      }
    });
    await ingestPaste(page, "Retried pasted text about dosage 500 mg.");
    const status = page.getByTestId("ingest-status");
    await expect(status).toHaveAttribute("data-kind", "network");
    await page.getByRole("button", { name: "Retry same request" }).click();
    await expect(status).toHaveAttribute("data-kind", "pending_retry");
    await expect(status).toContainText("not yet incorporated");
    await page.getByRole("button", { name: "Retry same request" }).click();
    await expect(status).toHaveAttribute("data-kind", "not_submitted");
    await expect(status).toContainText("membership");
    // not_submitted is final here: the UI offers no blind retry, and nothing was stored yet.
    expect(await stack.count(stack.a.workspaceId, "sources")).toBe(sources);
    // Starting again with the same text creates a NEW request (new ids), which is real.
    await ingestPaste(page, "Retried pasted text about dosage 500 mg.");
    await expect(status).toHaveAttribute("data-kind", "incorporated");
    expect(bodies).toHaveLength(4);
    expect(bodies[0]).toBe(bodies[1]);
    expect(bodies[1]).toBe(bodies[2]);
    expect(bodies[3]).not.toBe(bodies[2]);
    expect(await stack.count(stack.a.workspaceId, "sources")).toBe(sources + 1);
  });

  // (c) Real HTTP upload adapter: the browser file input, a real POST of the raw bytes to
  // /v1/workspaces/:id/ingest/upload, the real parser and database. Nothing here is route-mocked.
  for (const sample of [
    {
      name: "html upload",
      file: "ibuprofen.html",
      mediaType: "text/html",
      body: "<!doctype html><html><head><title>U</title></head><body><h1>Pain study</h1><p>Ibuprofen cut pain in 45% of cases.</p></body></html>",
      text: "Ibuprofen cut pain in 45% of cases.",
      blocks: ["heading h1", "paragraph"],
    },
    {
      name: "text upload",
      file: "notes.txt",
      mediaType: "text/plain",
      body: "Naproxen eased stiffness for 30 days.\n\nNo adverse events were reported.",
      text: "Naproxen eased stiffness for 30 days.",
      blocks: ["paragraph"],
    },
  ]) {
    test(`ingest ${sample.name}: stored as a source with an immutable snapshot, parsed on the server`, async ({
      page,
    }) => {
      await signIn(page, stack.a);
      const ws = stack.a.workspaceId;
      const sources = await stack.count(ws, "sources");
      const snapshots = await stack.count(ws, "source_snapshots");
      await page.getByRole("button", { name: "upload", exact: true }).click();
      await page.getByLabel("File").setInputFiles({
        name: sample.file,
        mimeType: sample.mediaType,
        buffer: Buffer.from(sample.body, "utf8"),
      });
      await expect(page.getByTestId("upload-selected")).toContainText(sample.file);
      const request = page.waitForRequest("**/v1/workspaces/*/ingest/upload");
      await page.getByRole("button", { name: "Ingest source" }).click();
      const sent = await request;
      expect(sent.method()).toBe("POST");
      expect(sent.headers()["content-type"]).toContain(sample.mediaType);
      expect(sent.postDataBuffer()?.toString("utf8")).toBe(sample.body);
      await expect(page.getByTestId("ingest-status")).toHaveAttribute("data-kind", "incorporated");
      await expect(page.getByTestId("snapshot-text")).toContainText(sample.text);
      for (const block of sample.blocks) {
        await expect(page.getByTestId("structure-blocks")).toContainText(block);
      }
      expect(await stack.count(ws, "sources")).toBe(sources + 1);
      expect(await stack.count(ws, "source_snapshots")).toBe(snapshots + 1);
      const stored = await stack.immutableRow(
        ws,
        "source_snapshots",
        (await page.getByTestId("snapshot-id").textContent()) ?? "",
      );
      expect(stored).not.toBeNull();
      expect(JSON.stringify(stored)).toContain(sample.text.slice(0, 12));
    });
  }

  test("ingest upload retry: after a dropped connection the same ids are resent and stored once (first attempt route-aborted, second is the real route)", async ({
    page,
  }) => {
    await signIn(page, stack.a);
    const ws = stack.a.workspaceId;
    const sources = await stack.count(ws, "sources");
    const snapshots = await stack.count(ws, "source_snapshots");
    const body = "Celecoxib reduced swelling in a small trial.";
    const seen: { headers: Record<string, string>; body: string }[] = [];
    await page.route("**/v1/workspaces/*/ingest/upload", async (route) => {
      const request = route.request();
      seen.push({
        headers: request.headers(),
        body: request.postDataBuffer()?.toString("utf8") ?? "",
      });
      if (seen.length === 1) await route.abort("internetdisconnected");
      else await route.continue();
    });
    await page.getByRole("button", { name: "upload", exact: true }).click();
    await page.getByLabel("File").setInputFiles({
      name: "retry.txt",
      mimeType: "text/plain",
      buffer: Buffer.from(body, "utf8"),
    });
    await expect(page.getByTestId("upload-selected")).toContainText("retry.txt");
    await page.getByRole("button", { name: "Ingest source" }).click();
    const status = page.getByTestId("ingest-status");
    await expect(status).toHaveAttribute("data-kind", "network");
    expect(await stack.count(ws, "sources")).toBe(sources);
    await page.getByRole("button", { name: "Retry same request" }).click();
    await expect(status).toHaveAttribute("data-kind", "incorporated");
    expect(seen).toHaveLength(2);
    const pick = (h: Record<string, string>) =>
      Object.fromEntries(Object.entries(h).filter(([k]) => k.startsWith("x-cboard-")));
    expect(pick(seen[1]?.headers ?? {})).toEqual(pick(seen[0]?.headers ?? {}));
    expect(Object.keys(pick(seen[0]?.headers ?? {})).length).toBeGreaterThanOrEqual(4);
    expect(seen[1]?.body).toBe(seen[0]?.body);
    await expect(page.getByTestId("snapshot-text")).toContainText("Celecoxib reduced swelling");
    expect(await stack.count(ws, "sources")).toBe(sources + 1);
    expect(await stack.count(ws, "source_snapshots")).toBe(snapshots + 1);
  });

  test("ink: draw, sync over HTTP, reload, recover from IndexedDB; offline work survives reload", async ({
    page,
    context,
  }, testInfo) => {
    // Diagnostic: tells incomplete persistence (a head still "open" in IndexedDB before reload),
    // incomplete loading (data in IndexedDB or on the server but not yet counted), and real loss
    // (absent from both) apart. Attached on every run, so a failure carries its own evidence.
    const attachState = async (label: string) => {
      const [browser, serverChunks, completed] = await Promise.all([
        journalSnapshot(page, stack.a).catch((e: unknown) => ({ error: String(e) })),
        stack.strokeChunks(stack.a.workspaceId),
        stack.completedStrokes(stack.a.workspaceId),
      ]);
      await testInfo.attach(`ink-state-${label}`, {
        contentType: "application/json",
        body: JSON.stringify(
          {
            label,
            browser,
            server: {
              completedStrokes: completed,
              chunks: serverChunks.map((c) => ({
                stroke_id: c.stroke_id,
                idx: c.idx,
                points: c.points.length,
              })),
            },
          },
          null,
          2,
        ),
      });
    };

    await signIn(page, stack.a);
    const surface = page.getByTestId("ink-surface");
    await expect(page.getByTestId("ink-status")).toHaveAttribute("data-store", "open");

    const drawStroke = async (y: number) => {
      // Measured per stroke: a reload resets the scroll position.
      await surface.scrollIntoViewIfNeeded();
      const box = await surface.boundingBox();
      if (!box) throw new Error("no ink surface");
      await page.mouse.move(box.x + 40, box.y + y);
      await page.mouse.down();
      for (let i = 1; i <= 12; i++) {
        await page.mouse.move(box.x + 40 + i * 20, box.y + y + Math.sin(i / 2) * 15);
      }
      await page.mouse.up();
    };

    await drawStroke(60);
    await expect(page.getByTestId("ink-synced")).toHaveText("1", { timeout: 15_000 });
    await expect(page.getByTestId("ink-pending")).toHaveText("0");
    expect(await stack.completedStrokes(stack.a.workspaceId)).toBe(1);

    // Reload: the session cookie persists; the stroke comes back from IndexedDB and is drawn.
    await page.reload();
    await expect(page.getByTestId("whoami")).toBeVisible();
    await expect(page.getByTestId("ink-status")).toContainText("1 stroke(s) on this device", {
      timeout: 15_000,
    });
    expect(await inkPixels(page)).toBeGreaterThan(50);

    // Offline: operations fail; the stroke is saved locally and stays pending.
    await context.route("**/v1/operations", (route) => route.abort("internetdisconnected"));
    await drawStroke(160);
    await expect(page.getByTestId("ink-status")).toContainText("2 stroke(s) on this device");
    await expect(page.getByTestId("ink-pending")).toHaveText("1");
    expect(await stack.completedStrokes(stack.a.workspaceId)).toBe(1);
    // "2 stroke(s)" appears once the FIRST chunk of the stroke is durable; the final chunk (which
    // carries the terminal state) is committed after pointerup. Reloading before that interrupts
    // the stroke (WB-04: a killed tab loses at most the last 100 ms), so wait for IndexedDB itself
    // to hold both heads sealed.
    await expect
      .poll(
        async () => {
          const snap = await journalSnapshot(page, stack.a);
          return snap.heads.length === 2 && snap.heads.every((h) => h.end_state === "completed");
        },
        { message: "both strokes sealed 'completed' in IndexedDB before reload", timeout: 15_000 },
      )
      .toBe(true);
    await attachState("before-offline-reload");

    // Reload while still offline: the pending stroke is recovered from IndexedDB, not lost.
    await page.reload();
    await expect(page.getByTestId("ink-status")).toContainText("2 stroke(s) on this device", {
      timeout: 15_000,
    });
    await expect(page.getByTestId("ink-pending")).toHaveText("1");
    await attachState("after-offline-reload");

    // Back online: the same journaled bytes are sent and acknowledged.
    await context.unroute("**/v1/operations");
    await page.getByRole("button", { name: "Sync now" }).click();
    await expect(page.getByTestId("ink-synced")).toHaveText("2", { timeout: 20_000 });
    await attachState("after-sync");
    expect(await stack.completedStrokes(stack.a.workspaceId)).toBe(2);

    // INV-2: the server holds exactly the points the browser journaled.
    const local = await journaledChunks(page, stack.a);
    const server = await stack.strokeChunks(stack.a.workspaceId);
    expect(server.length).toBe(local.length);
    const byKey = (c: { stroke_id: string; idx: number }) => `${c.stroke_id}:${String(c.idx)}`;
    const localByKey = new Map(local.map((c) => [byKey(c), c.points]));
    for (const chunk of server) {
      expect(localByKey.get(byKey(chunk)), byKey(chunk)).toEqual(chunk.points);
    }
  });
});

async function relationshipId(page: Page): Promise<string> {
  return page.evaluate(async () => {
    const workspace = (
      document.querySelector("[data-testid=workspace-select]") as HTMLSelectElement
    ).value;
    const r = await fetch(`/v1/workspaces/${workspace}/relationships`);
    return ((await r.json()) as { records: { id: string }[] }).records[0]?.id ?? "";
  });
}

/** Count of non-transparent pixels on the ink canvas. */
function inkPixels(page: Page): Promise<number> {
  return page.getByTestId("ink-canvas").evaluate((canvas: HTMLCanvasElement) => {
    const ctx = canvas.getContext("2d");
    if (!ctx) return 0;
    const { data } = ctx.getImageData(0, 0, canvas.width, canvas.height);
    let count = 0;
    for (let i = 3; i < data.length; i += 4) if ((data[i] ?? 0) > 0) count++;
    return count;
  });
}

/** Whole IndexedDB journal for the signed-in board, plus the visible status line. */
function journalSnapshot(
  page: Page,
  member: Member,
): Promise<{
  heads: { stroke_id: string; end_state: string }[];
  chunks: { stroke_id: string; index: number; points: number }[];
  outbox: unknown[];
  seals: unknown[];
  sync: unknown[];
  status: string;
}> {
  return page.evaluate(async (principal: string) => {
    const names = (await indexedDB.databases()).map((d) => d.name ?? "");
    const name = names.find((n) => n.startsWith(`cboard-ink-${principal}-`));
    if (!name) throw new Error(`no journal database for ${principal}`);
    const db = await new Promise<IDBDatabase>((resolve, reject) => {
      const open = indexedDB.open(name);
      open.onsuccess = () => {
        resolve(open.result);
      };
      open.onerror = () => {
        reject(open.error ?? new Error("open failed"));
      };
    });
    const all = (store: string) =>
      new Promise<Record<string, unknown>[]>((resolve, reject) => {
        const request = db.transaction(store, "readonly").objectStore(store).getAll();
        request.onsuccess = () => {
          resolve(request.result as Record<string, unknown>[]);
        };
        request.onerror = () => {
          reject(request.error ?? new Error("read failed"));
        };
      });
    const [heads, chunks, outbox, seals, sync] = await Promise.all(
      ["heads", "chunks", "outbox", "seals", "sync"].map(all),
    );
    db.close();
    const status = document.querySelector("[data-testid=ink-status]")?.textContent ?? "";
    return {
      heads: (heads ?? []).map((h) => ({
        stroke_id: String(h.stroke_id),
        end_state: String(h.end_state),
      })),
      chunks: (chunks ?? []).map((c) => ({
        stroke_id: String(c.stroke_id),
        index: Number(c.index),
        points: Array.isArray(c.points) ? c.points.length : -1,
      })),
      outbox: outbox ?? [],
      seals: seals ?? [],
      sync: sync ?? [],
      status,
    };
  }, member.principalId);
}

/** Every chunk in the browser's IndexedDB journal for the signed-in board. */
function journaledChunks(
  page: Page,
  member: Member,
): Promise<{ stroke_id: string; idx: number; points: unknown[] }[]> {
  return page.evaluate(async (principal: string) => {
    const names = (await indexedDB.databases()).map((d) => d.name ?? "");
    const name = names.find((n) => n.startsWith(`cboard-ink-${principal}-`));
    if (!name) throw new Error(`no journal database for ${principal}`);
    const db = await new Promise<IDBDatabase>((resolve, reject) => {
      const open = indexedDB.open(name);
      open.onsuccess = () => {
        resolve(open.result);
      };
      open.onerror = () => {
        reject(open.error ?? new Error("open failed"));
      };
    });
    const rows = await new Promise<{ stroke_id: string; index: number; points: unknown[] }[]>(
      (resolve, reject) => {
        const request = db.transaction("chunks", "readonly").objectStore("chunks").getAll();
        request.onsuccess = () => {
          resolve(request.result as { stroke_id: string; index: number; points: unknown[] }[]);
        };
        request.onerror = () => {
          reject(request.error ?? new Error("read failed"));
        };
      },
    );
    db.close();
    return rows.map((r) => ({ stroke_id: r.stroke_id, idx: r.index, points: r.points }));
  }, member.principalId);
}
