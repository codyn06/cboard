import { useCallback, useEffect, useRef, useState } from "react";

export interface DesktopPrefs {
  unload_ui_on_close: boolean;
}

export interface UpdateInfo {
  version: string;
  body: string | null;
}

export interface UpdateProgress {
  downloaded: number;
  total: number | null;
}

export interface DesktopUpdaterState {
  version: string | null;
  available: UpdateInfo | null;
  checking: boolean;
  checkedOnce: boolean;
  installing: boolean;
  progress: UpdateProgress | null;
  error: string | null;
}

export interface DesktopUpdaterController extends DesktopUpdaterState {
  checkNow: () => Promise<void>;
  installNow: () => Promise<void>;
}

const UPDATE_CHECK_INTERVAL_MS = 6 * 60 * 60 * 1000;

export function isDesktop(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

export function formatUpdatePercent(progress: UpdateProgress | null): number | null {
  if (!progress || !progress.total || progress.total <= 0) return null;
  return Math.min(100, Math.max(0, Math.round((progress.downloaded / progress.total) * 100)));
}

export async function getDesktopPrefs(): Promise<DesktopPrefs> {
  if (!isDesktop()) return { unload_ui_on_close: false };
  const { invoke } = await import("@tauri-apps/api/core");
  return invoke<DesktopPrefs>("get_desktop_prefs");
}

export async function setDesktopPrefs(unloadUiOnClose: boolean): Promise<DesktopPrefs> {
  if (!isDesktop()) return { unload_ui_on_close: unloadUiOnClose };
  const { invoke } = await import("@tauri-apps/api/core");
  return invoke<DesktopPrefs>("set_desktop_prefs", { unloadUiOnClose });
}

export async function getAppVersion(): Promise<string | null> {
  if (!isDesktop()) return null;
  const { invoke } = await import("@tauri-apps/api/core");
  return invoke<string>("get_app_version");
}

export async function checkForUpdate(): Promise<UpdateInfo | null> {
  if (!isDesktop()) return null;
  const { invoke } = await import("@tauri-apps/api/core");
  return invoke<UpdateInfo | null>("check_for_update");
}

export async function installUpdate(): Promise<void> {
  if (!isDesktop()) return;
  const { invoke } = await import("@tauri-apps/api/core");
  await invoke("install_update");
}

export async function onUpdateProgress(
  handler: (progress: UpdateProgress) => void,
): Promise<() => void> {
  if (!isDesktop()) return () => {};
  const { listen } = await import("@tauri-apps/api/event");
  return listen<UpdateProgress>("desktop-update-progress", (event) => {
    handler(event.payload);
  });
}

export async function onDesktopPrefsChanged(
  handler: (prefs: DesktopPrefs) => void,
): Promise<() => void> {
  if (!isDesktop()) return () => {};
  const { listen } = await import("@tauri-apps/api/event");
  return listen<DesktopPrefs>("desktop-prefs-changed", (event) => {
    handler(event.payload);
  });
}

function errorMessage(err: unknown): string {
  if (err instanceof Error) return err.message;
  return String(err);
}

export interface DesktopUpdaterStore {
  getState: () => DesktopUpdaterState;
  subscribe: (listener: (state: DesktopUpdaterState) => void) => () => void;
  initVersion: () => Promise<void>;
  runCheck: (silent: boolean) => Promise<void>;
  installNow: () => Promise<void>;
}

export interface DesktopUpdaterDeps {
  isDesktop: () => boolean;
  getAppVersion: () => Promise<string | null>;
  checkForUpdate: () => Promise<UpdateInfo | null>;
  installUpdate: () => Promise<void>;
  onUpdateProgress: (handler: (progress: UpdateProgress) => void) => Promise<() => void>;
}

const DEFAULT_UPDATER_DEPS: DesktopUpdaterDeps = {
  isDesktop,
  getAppVersion,
  checkForUpdate,
  installUpdate,
  onUpdateProgress,
};

/**
 * Pure, framework-independent state machine for desktop updates so unit tests exercise the
 * exact transitions used by `useDesktopUpdater`.
 */
export function createDesktopUpdaterStore(
  deps: DesktopUpdaterDeps = DEFAULT_UPDATER_DEPS,
): DesktopUpdaterStore {
  let state: DesktopUpdaterState = {
    version: null,
    available: null,
    checking: false,
    checkedOnce: false,
    installing: false,
    progress: null,
    error: null,
  };
  let checking = false;
  let installing = false;
  const listeners = new Set<(next: DesktopUpdaterState) => void>();

  const update = (patch: Partial<DesktopUpdaterState>) => {
    state = { ...state, ...patch };
    for (const listener of listeners) listener(state);
  };

  return {
    getState: () => state,
    subscribe: (listener) => {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    initVersion: async () => {
      if (!deps.isDesktop()) return;
      try {
        const version = await deps.getAppVersion();
        update({ version });
      } catch {
        // Non-fatal: Settings falls back to generic label.
      }
    },
    runCheck: async (silent: boolean) => {
      if (!deps.isDesktop() || checking || installing) return;
      checking = true;
      if (!silent) update({ checking: true, error: null });
      try {
        const info = await deps.checkForUpdate();
        update({
          available: info,
          checkedOnce: true,
          ...(silent ? {} : { error: null }),
        });
      } catch (err: unknown) {
        if (!silent) update({ error: errorMessage(err) });
      } finally {
        checking = false;
        update({ checking: false });
      }
    },
    installNow: async () => {
      if (!deps.isDesktop() || installing) return;
      installing = true;
      update({ installing: true, progress: null, error: null });

      let unlisten: (() => void) | null = null;
      try {
        unlisten = await deps.onUpdateProgress((progress) => {
          update({ progress });
        });
        await deps.installUpdate();
        // `install_update` only resolves without restarting when no release was installed (e.g. yanked/404).
        update({ available: null });
      } catch (err: unknown) {
        update({ error: errorMessage(err) });
      } finally {
        unlisten?.();
        installing = false;
        update({ installing: false, progress: null });
      }
    },
  };
}

/**
 * Shared desktop updater state for AppShell's top-bar button and SettingsDialog.
 * Runs a silent check on launch and every 6 hours; no-ops in browser sessions.
 */
export function useDesktopUpdater(): DesktopUpdaterController {
  const storeRef = useRef<DesktopUpdaterStore | null>(null);
  storeRef.current ??= createDesktopUpdaterStore();
  const store = storeRef.current;

  const [state, setState] = useState<DesktopUpdaterState>(() => store.getState());

  useEffect(() => {
    const unsubscribe = store.subscribe(setState);
    if (!isDesktop()) return unsubscribe;
    void store.initVersion();
    void store.runCheck(true);
    const id = window.setInterval(() => {
      void store.runCheck(true);
    }, UPDATE_CHECK_INTERVAL_MS);
    return () => {
      window.clearInterval(id);
      unsubscribe();
    };
  }, [store]);

  const checkNow = useCallback(async () => {
    await store.runCheck(false);
  }, [store]);

  const installNow = useCallback(async () => {
    await store.installNow();
  }, [store]);

  return {
    ...state,
    checkNow,
    installNow,
  };
}
