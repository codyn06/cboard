import type { CanonicalRef, Uuid } from "@cboard/contracts";
import { type StubResolver, type Workload } from "@cboard/ink-core";
import { CaptureUpdateAction, convertToExcalidrawElements } from "@excalidraw/excalidraw";
import type { ExcalidrawImperativeAPI } from "@excalidraw/excalidraw/types";
import { CARD_HEIGHT, CARD_WIDTH, type CardLayer } from "./cards.js";

const uuid = (n: number): Uuid =>
  `00000000-0000-4000-8000-${n.toString(16).padStart(12, "0")}` as Uuid;

/**
 * Adds the shared workload's non-ink objects as native Excalidraw elements: frames, cards
 * (rectangle + bound text, ref-backed), plain text, and arrows bound to two cards. One batch,
 * outside Excalidraw history.
 */
export function seedObjects(
  api: ExcalidrawImperativeAPI,
  cards: CardLayer,
  resolver: StubResolver,
  workload: Workload,
): void {
  const skeletons: NonNullable<Parameters<typeof convertToExcalidrawElements>[0]> = [];
  for (const f of workload.frames) {
    skeletons.push({
      type: "frame",
      id: f.id,
      x: f.x,
      y: f.y,
      width: f.w,
      height: f.h,
      children: [],
      name: f.id,
    });
  }
  workload.cards.forEach((c, i) => {
    const id = uuid(i + 1);
    resolver.define("Claim", id, c.title);
    const ref: CanonicalRef = { kind: "Claim", id, mode: "follow" };
    skeletons.push(cards.skeleton(c.id, ref, { x: c.x, y: c.y }));
  });
  for (const t of workload.texts) {
    skeletons.push({ type: "text", id: t.id, x: t.x, y: t.y, text: t.text, fontSize: 16 });
  }
  for (const c of workload.connectors) {
    const from = workload.cards.find((x) => x.id === c.from);
    const to = workload.cards.find((x) => x.id === c.to);
    if (!from || !to) continue;
    skeletons.push({
      type: "arrow",
      id: c.id,
      x: from.x + CARD_WIDTH / 2,
      y: from.y + CARD_HEIGHT / 2,
      start: { id: c.from },
      end: { id: c.to },
    });
  }
  const created = convertToExcalidrawElements(skeletons, { regenerateIds: false });
  api.updateScene({
    elements: [...api.getSceneElementsIncludingDeleted(), ...created],
    captureUpdate: CaptureUpdateAction.NEVER,
  });
}
