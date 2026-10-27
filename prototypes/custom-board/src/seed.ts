import type { CanonicalRef, Uuid } from "@cboard/contracts";
import type { StubResolver, Workload } from "@cboard/ink-core";
import type { Scene } from "./scene.js";

const uuid = (n: number): Uuid =>
  `00000000-0000-4000-8000-${n.toString(16).padStart(12, "0")}` as Uuid;

/**
 * Adds the shared workload's non-ink objects: frames, ref-backed cards (the resolver holds the
 * canonical Claim titles, the card keeps only its ref), plain text and connectors bound to two
 * cards. Containment is derived from geometry afterwards. Seeding is not an undo step.
 */
export function seedObjects(scene: Scene, resolver: StubResolver, workload: Workload): void {
  scene.batch(() => {
    for (const f of workload.frames) {
      scene.add({
        kind: "frame",
        id: f.id,
        locked: false,
        parent: null,
        name: f.id,
        box: { x: f.x, y: f.y, w: f.w, h: f.h },
      });
    }
    workload.cards.forEach((c, i) => {
      const id = uuid(i + 1);
      resolver.define("Claim", id, c.title);
      const ref: CanonicalRef = { kind: "Claim", id, mode: "follow" };
      scene.add({
        kind: "card",
        id: c.id,
        locked: false,
        parent: null,
        ref,
        box: { x: c.x, y: c.y, w: c.w, h: c.h },
      });
    });
    for (const t of workload.texts) {
      scene.add({
        kind: "text",
        id: t.id,
        locked: false,
        parent: null,
        text: t.text,
        box: { x: t.x, y: t.y, w: t.w, h: t.h },
      });
    }
    for (const c of workload.connectors) {
      if (c.from === c.to) continue;
      scene.add({
        kind: "connector",
        id: c.id,
        locked: false,
        parent: null,
        from: c.from,
        to: c.to,
      });
    }
    scene.adoptAll();
  });
}
