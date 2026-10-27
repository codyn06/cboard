import type { CanonicalRef } from "@cboard/contracts";
import { checkCardRef, type ResolvedDisplay, type StubResolver } from "@cboard/ink-core";
import { CaptureUpdateAction, convertToExcalidrawElements } from "@excalidraw/excalidraw";
import type {
  ExcalidrawElement,
  ExcalidrawTextElement,
} from "@excalidraw/excalidraw/element/types";
import type { ExcalidrawImperativeAPI } from "@excalidraw/excalidraw/types";

/**
 * Reference-backed cards (WB-10) built from native Excalidraw elements: a rectangle holding
 * `customData.ref` (the only canonical content it stores) plus a bound text element that is a
 * disposable display cache of the resolved object. A card never holds the only copy of
 * anything; the cache is rewritten whenever it diverges from the resolver, so editing the
 * cached text cannot change what the card claims to show.
 */
export const CARD_WIDTH = 200;
export const CARD_HEIGHT = 70;

const CARD_STYLE = {
  strokeColor: "#1e1e1e",
  backgroundColor: "#ffec99",
  fillStyle: "solid",
  roughness: 0,
} as const;

export function displayText(d: ResolvedDisplay): string {
  const rev = d.revision === null ? "" : ` · r${String(d.revision)}`;
  return `${d.title}${rev}${d.mode === "pinned" ? " (pinned)" : ""}`;
}

/** Reads title and revision back out of a card's rendered text. */
export function parseDisplay(text: string): { title: string; revision: number | null } {
  const m = /^(.*?)(?: · r(\d+))?(?: \(pinned\))?$/s.exec(text);
  return { title: m?.[1] ?? text, revision: m?.[2] === undefined ? null : Number(m[2]) };
}

export const cardRef = (e: ExcalidrawElement): CanonicalRef | null => {
  if (e.type !== "rectangle" || e.isDeleted) return null;
  const data = e.customData as { ref?: CanonicalRef } | undefined;
  return data?.ref ?? null;
};

const nonce = (): number => Math.floor(Math.random() * 2 ** 31);

const textOf = (e: ExcalidrawElement | undefined): ExcalidrawTextElement | null =>
  e?.type === "text" && !e.isDeleted ? e : null;

export class CardLayer {
  private readonly cache = new Map<string, string>();

  constructor(
    private readonly api: ExcalidrawImperativeAPI,
    private readonly resolver: StubResolver,
  ) {
    resolver.onChange(() => {
      this.cache.clear();
      this.sync();
    });
  }

  /** Validates the ref (kind-narrowed pinning), resolves it, and adds the card. */
  add(ref: CanonicalRef, at: { x: number; y: number }): string {
    checkCardRef(ref);
    const text = this.expected(ref);
    const rect = this.build(
      { id: undefined, x: at.x, y: at.y, ref },
      text,
      this.api.getSceneElementsIncludingDeleted(),
      CaptureUpdateAction.IMMEDIATELY,
    ).find((e) => e.type === "rectangle");
    if (!rect) throw new Error("card was not created");
    return rect.id;
  }

  /** Skeletons for seeding; the caller converts and inserts them in one batch. */
  skeleton(id: string, ref: CanonicalRef, at: { x: number; y: number }) {
    return {
      type: "rectangle" as const,
      id,
      x: at.x,
      y: at.y,
      width: CARD_WIDTH,
      height: CARD_HEIGHT,
      ...CARD_STYLE,
      customData: { ref },
      label: { text: this.expected(ref), fontSize: 16 },
    };
  }

  /** What the card shows, read from the rendered text element. */
  display(cardId: string): { title: string; revision: number | null } | null {
    const elements = this.api.getSceneElementsIncludingDeleted();
    const rect = elements.find((e) => e.id === cardId);
    if (!rect || !cardRef(rect)) return null;
    const bound = rect.boundElements?.find((b) => b.type === "text");
    const text = textOf(elements.find((e) => e.id === bound?.id));
    return text ? parseDisplay(text.originalText) : null;
  }

  /** The card's own stored fields: the ref and nothing else. */
  record(cardId: string): unknown {
    const rect = this.api.getSceneElementsIncludingDeleted().find((e) => e.id === cardId);
    return rect?.customData ?? null;
  }

  /**
   * Returns the elements with every stale or missing card text rebuilt from the resolver, or
   * null when all cards already match.
   */
  repair(elements: readonly ExcalidrawElement[]): ExcalidrawElement[] | null {
    const cards = elements.filter((e) => cardRef(e) !== null);
    if (cards.length === 0) return null;
    const byId = new Map(elements.map((e) => [e.id, e]));
    let out: ExcalidrawElement[] | null = null;
    for (const rect of cards) {
      const ref = cardRef(rect);
      if (!ref) continue;
      let expected: string;
      try {
        expected = this.expected(ref);
      } catch {
        continue;
      }
      const bound = rect.boundElements?.find((b) => b.type === "text");
      const text = textOf(byId.get(bound?.id ?? ""));
      if (text?.originalText === expected) continue;
      const converted = convertToExcalidrawElements(
        [
          {
            type: "rectangle",
            id: rect.id,
            x: rect.x,
            y: rect.y,
            width: rect.width,
            height: rect.height,
            label: { text: expected, fontSize: 16 },
          },
        ],
        { regenerateIds: false },
      );
      const newText = converted.find((e) => e.type === "text");
      if (!newText) continue;
      const patched: ExcalidrawElement = {
        ...rect,
        boundElements: [
          ...(rect.boundElements ?? []).filter((b) => b.type !== "text"),
          { id: newText.id, type: "text" },
        ],
        version: rect.version + 1,
        versionNonce: nonce(),
      };
      out ??= [...elements];
      const at = out.findIndex((e) => e.id === rect.id);
      out[at] = patched;
      if (text) {
        const oldAt = out.findIndex((e) => e.id === text.id);
        out[oldAt] = { ...text, isDeleted: true, version: text.version + 1, versionNonce: nonce() };
      }
      out.push(newText);
    }
    return out;
  }

  /** Re-resolve every card now (the resolver changed). Display cache only, not history. */
  sync(): void {
    const fixed = this.repair(this.api.getSceneElementsIncludingDeleted());
    if (fixed) this.api.updateScene({ elements: fixed, captureUpdate: CaptureUpdateAction.NEVER });
  }

  private expected(ref: CanonicalRef): string {
    const key = `${ref.kind}|${ref.id}|${ref.mode}|${String(ref.mode === "pinned" ? ref.revision : "")}`;
    const hit = this.cache.get(key);
    if (hit !== undefined) return hit;
    const text = displayText(this.resolver.resolve(ref));
    this.cache.set(key, text);
    return text;
  }

  private build(
    card: { id: string | undefined; x: number; y: number; ref: CanonicalRef },
    text: string,
    existing: readonly ExcalidrawElement[],
    capture: (typeof CaptureUpdateAction)[keyof typeof CaptureUpdateAction],
  ): ExcalidrawElement[] {
    const created = convertToExcalidrawElements([
      {
        type: "rectangle",
        ...(card.id ? { id: card.id } : {}),
        x: card.x,
        y: card.y,
        width: CARD_WIDTH,
        height: CARD_HEIGHT,
        ...CARD_STYLE,
        customData: { ref: card.ref },
        label: { text, fontSize: 16 },
      },
    ]);
    this.api.updateScene({ elements: [...existing, ...created], captureUpdate: capture });
    return created;
  }
}
