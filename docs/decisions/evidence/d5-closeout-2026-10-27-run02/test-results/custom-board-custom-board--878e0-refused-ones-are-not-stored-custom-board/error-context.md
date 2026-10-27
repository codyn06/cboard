# Instructions

- Following Playwright test failed.
- Explain why, be concise, respect Playwright best practices.
- Provide a snippet of code with the fix, if possible.

# Test info

- Name: custom-board.spec.ts >> custom-board: mid-stroke backpressure (synthetic input) >> BACKPRESSURE_midstroke: accepted points are all preserved, refused ones are not stored
- Location: tests\browser\custom-board.spec.ts:722:3

# Error details

```
Test timeout of 60000ms exceeded.
```

```
Error: page.evaluate: Test timeout of 60000ms exceeded.
```

# Page snapshot

```yaml
- generic [ref=e2]:
  - generic [ref=e3]:
    - generic:
      - generic "Board objects"
  - generic [ref=e4]:
    - generic [ref=e5]:
      - status [ref=e6]: "Capture paused: too much unsaved ink. 50000 points in 1 strokes are only in memory (not crash-safe)."
      - button "Retry saving" [ref=e7]
      - button "Export unsaved ink" [ref=e8]
    - toolbar "Board tools" [ref=e9]:
      - button "Draw" [pressed] [ref=e10]
      - button "Navigate" [ref=e11]
      - button "Add text" [ref=e12]
      - button "Connect cards" [ref=e13]
      - button "Lock" [ref=e14]
      - button "Unlock" [ref=e15]
      - button "Undo" [ref=e16]
    - generic [ref=e17]: "coalesced: supported · predicted: supported. Navigate mode: drag to move or pan, shift+drag to select, wheel to zoom. Tab walks objects, arrows move the selection."
```

# Test source

```ts
  630 |     expect(await page.locator(`[data-node-id="${card}"]`).getAttribute("aria-label")).toBe(
  631 |       "Card: Claim A, revision 1, following",
  632 |     );
  633 | 
  634 |     await page.keyboard.press("Space");
  635 |     expect(await bt<string[]>(page, "selection")).toEqual([t1]);
  636 |     await page.keyboard.press("ArrowRight");
  637 |     expect((await boxOf(page, t1)).x).toBe(110);
  638 |     await expect(page.locator(`[data-node-id="${t1}"]`)).toHaveAttribute("aria-label", /selected/);
  639 |   });
  640 | 
  641 |   test("ink is exposed to assistive tech only as a labeled count per frame", async ({ page }) => {
  642 |     await bt(page, "addFrame", "F", { x: 0, y: 0, w: 1200, h: 780 });
  643 |     await page.evaluate(() => window.__ink?.setMode("draw"));
  644 |     await replay(page, "rectangle-pen");
  645 |     await bt(page, "renderNow");
  646 |     const frame = page.locator('[data-node-id="F"]');
  647 |     await expect(frame).toHaveAttribute("aria-label", /1 ink stroke/);
  648 |     expect(await bt<number>(page, "inkCount", "F")).toBe(1);
  649 |     // No per-stroke DOM, canvas stays an unlabeled drawing surface.
  650 |     expect(await page.locator("[data-node-id]").count()).toBe(1);
  651 |   });
  652 | 
  653 |   test("edit commits on Enter, cancels on Escape, and is one undo step", async ({ page }) => {
  654 |     const t = await bt<string>(page, "addText", "hello", { x: 300, y: 300 });
  655 |     await bt(page, "renderNow");
  656 |     expect(await bt<boolean>(page, "edit", t)).toBe(true);
  657 |     const area = page.locator("textarea.text-editor");
  658 |     await expect(area).toBeFocused();
  659 |     await area.fill("hello world");
  660 |     await page.keyboard.press("Enter");
  661 |     await expect(area).toHaveCount(0);
  662 |     expect((await rec(page, t)).text).toBe("hello world");
  663 | 
  664 |     await bt(page, "edit", t);
  665 |     await area.fill("discarded");
  666 |     await page.keyboard.press("Escape");
  667 |     await expect(area).toHaveCount(0);
  668 |     expect((await rec(page, t)).text).toBe("hello world");
  669 | 
  670 |     // Keyboard route: focus the node, Enter opens the editor.
  671 |     await bt(page, "renderNow");
  672 |     await page.locator(`[data-node-id="${t}"]`).focus();
  673 |     await page.keyboard.press("Enter");
  674 |     await expect(area).toBeVisible();
  675 |     await page.keyboard.press("Escape");
  676 | 
  677 |     await bt(page, "undo");
  678 |     expect((await rec(page, t)).text).toBe("hello");
  679 |   });
  680 | 
  681 |   test("IME composition: Enter and Escape during composition do not commit or cancel", async ({
  682 |     page,
  683 |   }) => {
  684 |     const t = await bt<string>(page, "addText", "x", { x: 300, y: 300 });
  685 |     await bt(page, "renderNow");
  686 |     await bt(page, "edit", t);
  687 |     const area = page.locator("textarea.text-editor");
  688 |     await area.fill("");
  689 |     const cdp = await page.context().newCDPSession(page);
  690 |     await cdp.send("Input.imeSetComposition", {
  691 |       text: "にほ",
  692 |       selectionStart: 2,
  693 |       selectionEnd: 2,
  694 |     });
  695 |     expect((await bt<{ composing: boolean }>(page, "editor")).composing).toBe(true);
  696 |     // A real IME sends Enter/Escape as composing keydowns that the browser consumes; Playwright's
  697 |     // keyboard cannot mark them composing, so dispatch those events directly.
  698 |     await area.evaluate((el) => {
  699 |       for (const key of ["Enter", "Escape"]) {
  700 |         el.dispatchEvent(new KeyboardEvent("keydown", { key, isComposing: true, bubbles: true }));
  701 |       }
  702 |     });
  703 |     expect((await bt<{ open: boolean }>(page, "editor")).open).toBe(true);
  704 |     expect((await rec(page, t)).text).toBe("x");
  705 |     // Finish the composition, then Enter commits the composed text.
  706 |     await cdp.send("Input.insertText", { text: "日本" });
  707 |     await expect
  708 |       .poll(async () => (await bt<{ composing: boolean }>(page, "editor")).composing)
  709 |       .toBe(false);
  710 |     await page.keyboard.press("Enter");
  711 |     await expect(area).toHaveCount(0);
  712 |     expect((await rec(page, t)).text).toBe("日本");
  713 |   });
  714 | });
  715 | 
  716 | test.describe("custom-board: mid-stroke backpressure (synthetic input)", () => {
  717 |   /**
  718 |    * Synthetic PointerEvents prove the capture/recorder path, not hardware pen behaviour. One
  719 |    * pointermove carries one point, so the attempted count is the number of events dispatched.
  720 |    * Idle gaps between batches only let the recorder's own flush and failure timers run.
  721 |    */
  722 |   test("BACKPRESSURE_midstroke: accepted points are all preserved, refused ones are not stored", async ({
  723 |     page,
  724 |   }) => {
  725 |     await ready(page, "/?test=1&fast=1");
  726 |     await page.evaluate(() => {
  727 |       if (window.__inkTest) window.__inkTest.faults.failAppends = 1_000_000;
  728 |     });
  729 | 
> 730 |     const run = await page.evaluate(async () => {
      |                            ^ Error: page.evaluate: Test timeout of 60000ms exceeded.
  731 |       const ink = window.__ink;
  732 |       const surface = document.querySelector("[data-ink-surface]");
  733 |       if (!ink || !(surface instanceof HTMLElement)) throw new Error("hook or surface missing");
  734 |       const rect = surface.getBoundingClientRect();
  735 |       const fire = (type: string, i: number) =>
  736 |         surface.dispatchEvent(
  737 |           new PointerEvent(type, {
  738 |             pointerId: 91,
  739 |             pointerType: "pen",
  740 |             isPrimary: true,
  741 |             bubbles: true,
  742 |             cancelable: true,
  743 |             clientX: rect.left + 100 + (i % 600),
  744 |             clientY: rect.top + 100 + (Math.floor(i / 600) % 400),
  745 |             pressure: 0.4,
  746 |             button: type === "pointermove" ? -1 : 0,
  747 |             buttons: type === "pointerup" ? 0 : 1,
  748 |           }),
  749 |         );
  750 |       const gap = () => new Promise<void>((r) => setTimeout(r, 60));
  751 |       ink.setMode("draw");
  752 |       fire("pointerdown", 0);
  753 |       let attempted = 1;
  754 |       let softAt: number | null = null;
  755 |       let pausedAt: number | null = null;
  756 |       let maxUnsaved = 0;
  757 |       for (let i = 1; i < 80_000 && pausedAt === null; i++) {
  758 |         fire("pointermove", i);
  759 |         attempted++;
  760 |         if (i % 500 === 0) {
  761 |           const s = ink.status();
  762 |           maxUnsaved = Math.max(maxUnsaved, s.unsavedPoints);
  763 |           if (softAt === null && s.nearLimit) softAt = s.unsavedPoints;
  764 |           if (s.capturePaused) pausedAt = attempted;
  765 |         }
  766 |         if (i % 10_000 === 0) await gap();
  767 |       }
  768 |       // Exact figures after the loop, then keep sending points to a paused recorder.
  769 |       const afterPause = ink.status();
  770 |       const attemptedAtPause = attempted;
  771 |       for (let i = 0; i < 2_000; i++) {
  772 |         fire("pointermove", attempted++);
  773 |       }
  774 |       const stillPaused = ink.status();
  775 |       fire("pointerup", attempted);
  776 |       return {
  777 |         attemptedAtPause,
  778 |         attemptedTotal: attempted,
  779 |         softAt,
  780 |         maxUnsaved,
  781 |         afterPause,
  782 |         stillPaused,
  783 |       };
  784 |     });
  785 | 
  786 |     // Attempted is not accepted: the recorder refused the points past the hard limit.
  787 |     expect(run.softAt).not.toBeNull();
  788 |     expect(run.softAt).toBeGreaterThanOrEqual(40_000);
  789 |     expect(run.afterPause.capturePaused).toBe(true);
  790 |     expect(run.afterPause.unsavedPoints).toBeLessThanOrEqual(50_000);
  791 |     expect(run.afterPause.unsavedPoints).toBeLessThan(run.attemptedTotal);
  792 |     const accepted = run.afterPause.unsavedPoints;
  793 |     expect(accepted).toBe(50_000);
  794 |     // Points sent after the pause are refused, never accepted.
  795 |     expect(run.stillPaused.unsavedPoints).toBe(accepted);
  796 | 
  797 |     // The visible status, a refused new stroke, and the failed state.
  798 |     await expect.poll(async () => (await status(page))?.state).toBe("failed");
  799 |     await expect(page.locator(".ink-save-status")).toHaveAttribute("data-warning", "true");
  800 |     await expect(page.getByTestId("save-status")).toContainText(/capture paused/i);
  801 |     await expect(page.getByTestId("save-status")).toContainText(/unsaved ink/i);
  802 |     await pointer(page, "pointerdown", { id: 92, kind: "pen", x: 50, y: 50 });
  803 |     await pointer(page, "pointerup", { id: 92, kind: "pen", x: 50, y: 50 });
  804 |     expect(await page.evaluate(() => window.__ink?.inking())).toBe(false);
  805 |     const refused = await status(page);
  806 |     expect(refused?.unsavedStrokes).toBe(1);
  807 |     expect(refused?.unsavedPoints).toBe(accepted);
  808 | 
  809 |     // Every accepted point is still in the unsaved (memory) view, in order, once. The terminal
  810 |     // state is only QUEUED: the store holds nothing for this stroke yet.
  811 |     const queued = await page.evaluate(() => {
  812 |       const unsaved = window.__ink?.exportUnsaved() ?? [];
  813 |       const only = unsaved[0];
  814 |       const chunks = [...(only?.chunks ?? [])].sort((a, b) => a.index - b.index);
  815 |       const points = chunks.flatMap((c) => [...c.points]);
  816 |       (window as unknown as { accepted: unknown }).accepted = points;
  817 |       return {
  818 |         strokes: unsaved.length,
  819 |         terminal: only?.terminal ?? null,
  820 |         indexes: chunks.map((c) => c.index),
  821 |         count: points.length,
  822 |       };
  823 |     });
  824 |     expect(queued.strokes).toBe(1);
  825 |     expect(queued.terminal).toBe("interrupted");
  826 |     expect(queued.count).toBe(accepted);
  827 |     expect(queued.indexes).toEqual(queued.indexes.map((_, i) => i));
  828 |     expect(await strokes(page)).toHaveLength(0);
  829 |     expect(await page.evaluate(() => window.__inkTest?.injected().length)).toBeGreaterThan(0);
  830 | 
```