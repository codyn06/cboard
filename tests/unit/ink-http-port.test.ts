import { newId } from "@cboard/contracts";
import {
  HttpInkPort,
  InkJournal,
  InkPortError,
  ManagedJournalStore,
  MemoryBackend,
  StoreUnavailableError,
  type EnvelopeBuilder,
} from "@cboard/ink";
import { describe, expect, it } from "vitest";

const json = (status: number, body: unknown): Response =>
  new Response(JSON.stringify(body), { status });

function portWith(handler: (url: string, init: RequestInit | undefined) => Response) {
  const calls: { url: string; init: RequestInit | undefined }[] = [];
  const port = new HttpInkPort({
    baseUrl: "http://api.test",
    workspaceId: "ws",
    csrf: { header: "x-cboard-csrf", token: "tok" },
    fetch: (input, init) => {
      const url = typeof input === "string" ? input : "unexpected request type";
      calls.push({ url, init });
      return Promise.resolve(handler(url, init));
    },
  });
  return { port, calls };
}

const meta = {
  revision: 3,
  board_id: "b",
  pointer_type: "pen",
  coordinate_space: "board",
  end_state: "open",
};

describe("HttpInkPort", () => {
  it("INK_http_port_pages_the_chunk_list_and_reports_the_last_head_revision", async () => {
    const { port, calls } = portWith((url) =>
      url.includes("after=-1")
        ? json(200, {
            ...meta,
            revision: 2,
            chunks: [{ idx: 0, id: "c0", digest: "d0" }],
            next_after_idx: 0,
          })
        : json(200, {
            ...meta,
            chunks: [{ idx: 1, id: "c1", digest: "d1" }],
            next_after_idx: null,
          }),
    );
    const view = await port.stroke("s1");
    expect(view).toMatchObject({ revision: 3, board_id: "b", end_state: "open" });
    expect(view?.chunks).toEqual([
      { id: "c0", index: 0, digest: "d0" },
      { id: "c1", index: 1, digest: "d1" },
    ]);
    expect(calls.map((c) => c.url)).toEqual([
      "http://api.test/v1/workspaces/ws/strokes/s1/chunk-list?after=-1&limit=500",
      "http://api.test/v1/workspaces/ws/strokes/s1/chunk-list?after=0&limit=500",
    ]);
    expect(calls[0]?.init?.credentials).toBe("same-origin");
  });

  it("INK_http_port_unknown_stroke_is_null_and_refusals_are_errors_not_empty_ink", async () => {
    expect(await portWith(() => json(404, {})).port.stroke("s")).toBeNull();
    for (const status of [401, 403, 500]) {
      const { port } = portWith(() => json(status, { error: { code: "X" } }));
      await expect(port.stroke("s")).rejects.toMatchObject({ status });
      await expect(port.chunks("s", 0, 1)).rejects.toBeInstanceOf(InkPortError);
    }
  });

  it("INK_http_port_reads_chunk_bodies_by_range_verbatim", async () => {
    const points = [{ x: 1.5, y: 2, t: 0, pressure: 0.5 }];
    const { port, calls } = portWith(() =>
      json(200, {
        ...meta,
        chunks: [{ idx: 2, id: "c2", digest: "d2", points }],
        next_after_idx: null,
      }),
    );
    expect(await port.chunks("s", 2, 3)).toEqual([{ id: "c2", index: 2, digest: "d2", points }]);
    expect(calls[0]?.url).toContain("/chunks?after=1&limit=1");
  });

  it("INK_http_port_submits_with_csrf_and_treats_a_503_as_transport", async () => {
    const receipt = { outcome: "ACCEPTED", operation_id: "op" };
    const ok = portWith(() => json(200, { receipt }));
    expect(await ok.port.submit("{}")).toEqual(receipt);
    expect(ok.calls[0]?.init).toMatchObject({
      method: "POST",
      body: "{}",
      headers: { "x-cboard-csrf": "tok", "content-type": "application/json" },
    });
    // A conflict is a real, terminal answer and is returned.
    const conflict = { outcome: "CONFLICTED", reason_code: "STALE_PRECONDITION" };
    expect(await portWith(() => json(409, { receipt: conflict })).port.submit("{}")).toEqual(
      conflict,
    );
    // The retry-exhausted receipt is never stored server-side, so it must be retried.
    const busy = portWith(() => json(503, { receipt: { outcome: "CONFLICTED" } }));
    await expect(busy.port.submit("{}")).rejects.toMatchObject({ status: 503 });
    await expect(portWith(() => json(403, { error: {} })).port.submit("{}")).rejects.toMatchObject({
      status: 403,
    });
  });
});

describe("ManagedJournalStore", () => {
  const builder: EnvelopeBuilder = {
    build: () => {
      throw new Error("not used");
    },
  };

  it("INK_managed_journal_fails_fast_until_open_then_hands_over_captured_counts", async () => {
    const states: string[] = [];
    let opened = (): void => undefined;
    const available = new Promise<void>((resolve) => {
      opened = resolve;
    });
    let release: (journal: InkJournal) => void = () => undefined;
    const store = new ManagedJournalStore(
      () =>
        new Promise<InkJournal>((resolve) => {
          release = resolve;
        }),
      {
        state: (s) => {
          states.push(s);
        },
        available: () => {
          opened();
        },
        error: () => undefined,
      },
    );
    store.start();
    const id = newId();
    store.noteCaptured(id, 5);
    await expect(store.seal(id, "completed")).rejects.toBeInstanceOf(StoreUnavailableError);
    expect(await store.strokes()).toEqual([]);

    const journal = new InkJournal(new MemoryBackend(), {
      scope: { boardId: newId(), frameId: null },
      builder,
    });
    release(journal);
    await available;
    expect(states).toEqual(["opening", "open"]);
    expect(store.journal).toBe(journal);
    expect((await journal.counts(id)).captured_points).toBe(5);
  });

  it("INK_managed_journal_reports_a_failed_open_and_stays_unavailable", async () => {
    const errors: unknown[] = [];
    let reported = (): void => undefined;
    const failed = new Promise<void>((resolve) => {
      reported = resolve;
    });
    const store = new ManagedJournalStore(() => Promise.reject(new Error("blocked")), {
      state: () => undefined,
      available: () => undefined,
      error: (e) => {
        errors.push(e);
        reported();
      },
    });
    store.start();
    await failed;
    expect(errors).toHaveLength(1);
    expect(store.status).toBe("closed");
    await expect(store.chunks("s")).rejects.toBeInstanceOf(StoreUnavailableError);
  });
});
