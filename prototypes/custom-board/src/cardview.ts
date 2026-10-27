import type { ResolvedDisplay, StubResolver } from "@cboard/ink-core";
import type { Scene } from "./scene.js";

export interface CardDisplay {
  title: string;
  revision: number | null;
  mode: "follow" | "pinned";
  unresolved: boolean;
}

/**
 * What a card shows, resolved from its ref through the resolver. The cache is disposable:
 * any resolver change clears it and the next render resolves again. The card node itself
 * stores only the ref, so nothing here is ever the only copy of anything (WB-10).
 */
export class CardView {
  /** Changes whenever the cache is dropped, so layers know to re-render card text. */
  epoch = 0;
  private readonly cache = new Map<string, CardDisplay>();
  private readonly listeners = new Set<() => void>();

  constructor(
    private readonly scene: Scene,
    private readonly resolver: StubResolver,
  ) {
    resolver.onChange(() => {
      this.cache.clear();
      this.epoch++;
      for (const l of this.listeners) l();
    });
  }

  onChange(listener: () => void): void {
    this.listeners.add(listener);
  }

  display(cardId: string): CardDisplay {
    const cached = this.cache.get(cardId);
    if (cached) return cached;
    const node = this.scene.get(cardId);
    if (node?.kind !== "card") throw new Error(`no card ${cardId}`);
    let display: CardDisplay;
    try {
      const d: ResolvedDisplay = this.resolver.resolve(node.ref);
      display = { title: d.title, revision: d.revision, mode: d.mode, unresolved: false };
    } catch {
      display = {
        title: "Unresolved reference",
        revision: null,
        mode: node.ref.mode,
        unresolved: true,
      };
    }
    this.cache.set(cardId, display);
    return display;
  }
}
