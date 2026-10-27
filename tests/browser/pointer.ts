import type { Page } from "@playwright/test";

/** Synthetic pointer input on the drawing surface (`[data-ink-surface]`), in surface pixels. */
export interface PointerInput {
  id: number;
  kind: "pen" | "touch" | "mouse";
  x: number;
  y: number;
  buttons?: number;
}

export async function pointer(
  page: Page,
  type: "pointerdown" | "pointermove" | "pointerup" | "pointercancel" | "lostpointercapture",
  p: PointerInput,
  selector = "[data-ink-surface]",
): Promise<void> {
  await page.evaluate(
    ([t, input, sel]) => {
      const el = document.querySelector(sel);
      if (!(el instanceof HTMLElement)) throw new Error(`no element ${sel}`);
      const rect = el.getBoundingClientRect();
      el.dispatchEvent(
        new PointerEvent(t, {
          pointerId: input.id,
          pointerType: input.kind,
          isPrimary: true,
          bubbles: true,
          cancelable: true,
          clientX: rect.left + input.x,
          clientY: rect.top + input.y,
          pressure: input.kind === "mouse" ? 0.5 : 0.4,
          button: t === "pointermove" ? -1 : 0,
          buttons: input.buttons ?? (t === "pointerdown" || t === "pointermove" ? 1 : 0),
        }),
      );
    },
    [type, p, selector] as const,
  );
}

/** A small drag: down, moves along a straight line, up. */
export async function drag(
  page: Page,
  kind: PointerInput["kind"],
  id: number,
  from: { x: number; y: number },
  to: { x: number; y: number },
  steps = 6,
): Promise<void> {
  await pointer(page, "pointerdown", { id, kind, ...from });
  for (let i = 1; i <= steps; i++) {
    const u = i / steps;
    await pointer(page, "pointermove", {
      id,
      kind,
      x: from.x + (to.x - from.x) * u,
      y: from.y + (to.y - from.y) * u,
    });
  }
  await pointer(page, "pointerup", { id, kind, ...to });
}

export async function wheel(page: Page, x: number, y: number, deltaY: number): Promise<void> {
  await page.evaluate(
    ([px, py, dy]) => {
      const el = document.querySelector("[data-ink-surface]");
      if (!(el instanceof HTMLElement)) throw new Error("no surface");
      const rect = el.getBoundingClientRect();
      const target = document.elementFromPoint(rect.left + px, rect.top + py) ?? el;
      target.dispatchEvent(
        new WheelEvent("wheel", {
          deltaY: dy,
          clientX: rect.left + px,
          clientY: rect.top + py,
          bubbles: true,
          cancelable: true,
        }),
      );
    },
    [x, y, deltaY] as const,
  );
}
