import { useCallback, useSyncExternalStore } from "react";

/**
 * Colour theme, per device (owner decision 2026-11-22): Light, Dark or Match system. The choice
 * lives in localStorage; the resolved theme is applied as `data-theme` on <html> (tokens.css
 * redefines the design tokens under [data-theme="dark"]) and mirrored in `color-scheme`.
 * public/theme-init.js applies the same rule before first paint.
 */
export type ThemePreference = "light" | "dark" | "system";
export type ResolvedTheme = "light" | "dark";

export const THEME_KEY = "cboard.theme";
const QUERY = "(prefers-color-scheme: dark)";

/** Anything but a known value (missing, edited by hand, from an older build) means system. */
export function parsePreference(raw: string | null | undefined): ThemePreference {
  return raw === "light" || raw === "dark" ? raw : "system";
}

export function resolveTheme(preference: ThemePreference, systemDark: boolean): ResolvedTheme {
  return preference === "system" ? (systemDark ? "dark" : "light") : preference;
}

function storedPreference(): ThemePreference {
  try {
    return parsePreference(localStorage.getItem(THEME_KEY));
  } catch {
    return "system"; // storage blocked
  }
}

const systemDark = () => window.matchMedia(QUERY).matches;

/** Writes data-theme and color-scheme for the current preference and returns the result. */
export function applyTheme(preference: ThemePreference = storedPreference()): ResolvedTheme {
  const resolved = resolveTheme(preference, systemDark());
  const root = document.documentElement;
  if (root.dataset["theme"] !== resolved) root.dataset["theme"] = resolved;
  root.style.colorScheme = resolved;
  return resolved;
}

const listeners = new Set<() => void>();
const notify = () => {
  for (const listener of listeners) listener();
};
let watching = false;
/** One OS listener for the page: it matters only while the preference is system. */
function watchSystem(): void {
  if (watching) return;
  watching = true;
  window.matchMedia(QUERY).addEventListener("change", () => {
    if (storedPreference() === "system") {
      applyTheme();
      notify();
    }
  });
  // Another tab changed the choice.
  window.addEventListener("storage", (event) => {
    if (event.key === THEME_KEY || event.key === null) {
      applyTheme();
      notify();
    }
  });
}

/** Applies the stored preference and starts following the OS and other tabs. */
export function initTheme(): void {
  applyTheme();
  watchSystem();
}

export function setThemePreference(preference: ThemePreference): void {
  try {
    if (preference === "system") localStorage.removeItem(THEME_KEY);
    else localStorage.setItem(THEME_KEY, preference);
  } catch {
    /* storage blocked: the choice lasts until reload */
  }
  applyTheme(preference);
  notify();
}

function subscribe(listener: () => void): () => void {
  watchSystem();
  listeners.add(listener);
  return () => listeners.delete(listener);
}
const snapshot = (): string =>
  `${storedPreference()}|${resolveTheme(storedPreference(), systemDark())}`;

export function useTheme(): {
  preference: ThemePreference;
  resolved: ResolvedTheme;
  setPreference: (preference: ThemePreference) => void;
} {
  const [preference, resolved] = useSyncExternalStore(subscribe, snapshot).split("|") as [
    ThemePreference,
    ResolvedTheme,
  ];
  return { preference, resolved, setPreference: useCallback(setThemePreference, []) };
}
