import { downloadJson } from "./pentest.js";
import type { UnsavedStroke } from "./recorder.js";
import type { SessionStatus } from "./session.js";

/** Plain-language save status. Unsaved ink is only in memory and is not crash-safe. */
export function describeStatus(s: SessionStatus): string {
  const unsaved =
    s.unsavedPoints > 0
      ? ` ${String(s.unsavedPoints)} points in ${String(s.unsavedStrokes)} strokes are only in memory (not crash-safe).`
      : "";
  if (s.store === "blocked") {
    return `Ink storage is blocked by another tab.${unsaved || " New ink stays in memory until it opens."}`;
  }
  if (s.capturePaused) return `Capture paused: too much unsaved ink.${unsaved}`;
  switch (s.state) {
    case "failed":
      return `Ink NOT saved (${s.lastError ?? "unknown error"}). Retry or export it.${unsaved}`;
    case "retrying":
      return `Saving ink failed; retrying (attempt ${String(s.attempts)}).${unsaved}`;
    case "saving":
      return s.nearLimit ? `Saving… unsaved ink is near the limit.${unsaved}` : "Saving…";
    case "saved":
      return s.store === "open" ? "All ink saved" : `Ink storage ${s.store}.`;
  }
}

/** A warning is shown whenever anything is not durable or storage is not open. */
export function needsWarning(s: SessionStatus): boolean {
  return s.store !== "open" || s.state === "retrying" || s.state === "failed" || s.capturePaused;
}

/**
 * The visible save status (role=status), with Retry and Export actions when saving failed.
 * Shared by both prototypes; marked data-ink-ignore so its buttons never start ink.
 */
export class SaveStatusView {
  readonly element: HTMLElement;
  private readonly text: HTMLElement;
  private readonly retryButton: HTMLButtonElement;
  private readonly exportButton: HTMLButtonElement;

  constructor(parent: HTMLElement, actions: { retry(): void; exportUnsaved(): UnsavedStroke[] }) {
    this.element = document.createElement("div");
    this.element.className = "ink-save-status";
    this.element.dataset["inkIgnore"] = "";
    this.text = document.createElement("span");
    this.text.setAttribute("role", "status");
    this.text.setAttribute("aria-live", "polite");
    this.text.dataset["testid"] = "save-status";
    this.retryButton = document.createElement("button");
    this.retryButton.type = "button";
    this.retryButton.textContent = "Retry saving";
    this.retryButton.onclick = () => {
      actions.retry();
    };
    this.exportButton = document.createElement("button");
    this.exportButton.type = "button";
    this.exportButton.textContent = "Export unsaved ink";
    this.exportButton.onclick = () => {
      downloadJson(`unsaved-ink-${String(Date.now())}.json`, actions.exportUnsaved());
    };
    this.element.append(this.text, this.retryButton, this.exportButton);
    parent.append(this.element);
    this.update(null);
  }

  update(s: SessionStatus | null): void {
    this.text.textContent = s ? describeStatus(s) : "Starting…";
    const warn = s !== null && needsWarning(s);
    this.element.dataset["warning"] = String(warn);
    this.element.style.color = warn ? "#b91c1c" : "";
    this.retryButton.hidden = s?.state !== "failed";
    this.exportButton.hidden = !(
      s &&
      s.unsavedPoints > 0 &&
      (s.state === "failed" || s.store !== "open")
    );
  }
}
