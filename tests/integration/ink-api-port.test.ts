import { CSRF_HEADER } from "@cboard/api";
import type { Uuid } from "@cboard/contracts";
import { HttpInkPort, InkPortError, StrokeSyncEngine } from "@cboard/ink";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { startApi, type Login, type RunningApi } from "./api-helpers.js";
import { World } from "./harness.js";
import { at, draw, newClient, newStroke } from "./ink-helpers.js";

let w: World;
let other: World;
let api: RunningApi;
let boardId: Uuid;
beforeAll(async () => {
  w = await World.create();
  other = await World.create();
  api = await startApi(w);
  boardId = await w.seedBoard();
});
afterAll(async () => {
  await api.close();
  await w.close();
  await other.close();
});

/** A browser-like fetch: the session cookie and same-origin proof ride on every request. */
function portFor(login: Login | null, workspaceId: string): HttpInkPort {
  return new HttpInkPort({
    baseUrl: api.origin,
    workspaceId,
    csrf: { header: CSRF_HEADER, token: login?.csrf ?? "" },
    fetch: (input, init) =>
      fetch(input, {
        ...init,
        headers: {
          ...(init?.headers as Record<string, string> | undefined),
          origin: api.origin,
          ...(login ? { cookie: login.cookie } : {}),
        },
      }),
  });
}

describe("ink sync port over the authenticated API", () => {
  it("INK_api_port_syncs_offline_ink_unchanged_after_a_board_edit", async () => {
    const port = portFor(api.login(w.human.id), w.workspace);
    const device = newClient(w, boardId);
    const engine = new StrokeSyncEngine(device.journal, port);
    const s = newStroke();
    const drawn = await draw(device, s, 3, "completed");
    const { content } = await w.head("Board", boardId);
    await w.seedRecord("Board", boardId, { ...content, title: "edited elsewhere" }, 2);

    const [outcome] = await engine.syncAll({ reconcile: true });
    expect(outcome).toMatchObject({ status: "synced", retry: false });
    const view = await port.stroke(s.stroke_id);
    expect(view).toMatchObject({
      board_id: boardId,
      pointer_type: "pen",
      coordinate_space: "board",
      end_state: "completed",
    });
    expect(view?.chunks.map((c) => c.digest)).toEqual(drawn.map((c) => c.digest));
    const read = await port.chunks(s.stroke_id, 0, 3);
    expect(read.map((c) => c.points)).toEqual(drawn.map((c) => c.points));
  });

  it("INK_api_port_non_members_and_foreign_workspaces_get_nothing", async () => {
    const owner = portFor(api.login(w.human.id), w.workspace);
    const device = newClient(w, boardId);
    const s = newStroke();
    await draw(device, s, 1);
    const entry = at(await device.journal.pendingOutbox(s.stroke_id), 0);
    await owner.submit(entry.envelope_json ?? "");

    // Another workspace's member asking about this workspace: refused, no ink, no oracle.
    const outsider = portFor(api.login(other.human.id), w.workspace);
    await expect(outsider.stroke(s.stroke_id)).rejects.toMatchObject({ status: 403 });
    await expect(outsider.chunks(s.stroke_id, 0, 1)).rejects.toBeInstanceOf(InkPortError);
    await expect(outsider.submit(entry.envelope_json ?? "")).rejects.toMatchObject({ status: 403 });
    // A member of the other workspace reading their own workspace never sees this stroke.
    const own = portFor(api.login(other.human.id), other.workspace);
    expect(await own.stroke(s.stroke_id)).toBeNull();
    // No session at all.
    const anonymous = portFor(null, w.workspace);
    await expect(anonymous.stroke(s.stroke_id)).rejects.toMatchObject({ status: 401 });
  });
});
