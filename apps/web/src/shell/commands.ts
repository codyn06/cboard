import { useEffect, useRef, useSyncExternalStore } from "react";

/**
 * View commands: actions the open view can perform (fit, pen mode), run from the command
 * palette or a shortcut. A view registers a handler while it is mounted; the palette only
 * lists commands that some view currently handles.
 */
export type CommandName = "fit" | "zoom-in" | "zoom-out" | "zoom-reset" | "pen-mode";

export const COMMAND_LABEL: Record<CommandName, string> = {
  fit: "Fit to content",
  "zoom-in": "Zoom in",
  "zoom-out": "Zoom out",
  "zoom-reset": "Zoom to 100%",
  "pen-mode": "Toggle pen mode",
};

const handlers = new Map<CommandName, Set<() => void>>();
const listeners = new Set<() => void>();
let snapshot: CommandName[] = [];

function changed() {
  snapshot = [...handlers.entries()].filter(([, set]) => set.size).map(([name]) => name);
  for (const listener of listeners) listener();
}

export function runCommand(name: CommandName): boolean {
  const set = handlers.get(name);
  if (!set?.size) return false;
  for (const handler of set) handler();
  return true;
}

/** Registers `handler` for `name` while the calling component is mounted. */
export function useCommand(name: CommandName, handler: () => void): void {
  const latest = useRef(handler);
  latest.current = handler;
  useEffect(() => {
    const run = () => {
      latest.current();
    };
    const set = handlers.get(name) ?? new Set();
    set.add(run);
    handlers.set(name, set);
    changed();
    return () => {
      set.delete(run);
      changed();
    };
  }, [name]);
}

/** The commands some mounted view handles right now. */
export function useAvailableCommands(): CommandName[] {
  return useSyncExternalStore(
    (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    () => snapshot,
  );
}
