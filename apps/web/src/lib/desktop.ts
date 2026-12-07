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

/**
 * Shared desktop updater state for AppShell's top-bar button and SettingsDialog.
 * Runs a silent check on launch and every 6 hours; no-ops in browser sessions.
 */
export function useDesktopUpdater(): DesktopUpdaterController {
  const [version, setVersion] = useState<string | null>(null);
  const [available, setAvailable] = useState<UpdateInfo | null>(null);
  const [checking, setChecking] = useState(false);
  const [checkedOnce, setCheckedOnce] = useState(false);
  const [installing, setInstalling] = useState(false);
  const [progress, setProgress] = useState<UpdateProgress | null>(null);
  const [error, setError] = useState<string | null>(null);

  const checkingRef = useRef(false);
  const installingRef = useRef(false);
  const mountedRef = useRef(true);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const runCheck = useCallback(async (silent: boolean) => {
    if (!isDesktop() || checkingRef.current || installingRef.current) return;
    checkingRef.current = true;
    if (!silent && mountedRef.current) {
      setChecking(true);
      setError(null);
    }
    try {
      const info = await checkForUpdate();
      if (!mountedRef.current) return;
      setAvailable(info);
      setCheckedOnce(true);
      if (!silent) setError(null);
    } catch (err: unknown) {
      if (!mountedRef.current) return;
      if (!silent) setError(errorMessage(err));
    } finally {
      checkingRef.current = false;
      if (mountedRef.current) setChecking(false);
    }
  }, []);

  const checkNow = useCallback(async () => {
    await runCheck(false);
  }, [runCheck]);

  const installNow = useCallback(async () => {
    if (!isDesktop() || installingRef.current) return;
    installingRef.current = true;
    setInstalling(true);
    setProgress(null);
    setError(null);

    let unlisten: (() => void) | null = null;
    try {
      unlisten = await onUpdateProgress((p) => {
        if (mountedRef.current) setProgress(p);
      });
      await installUpdate();
    } catch (err: unknown) {
      if (mountedRef.current) {
        setError(errorMessage(err));
        setInstalling(false);
        setProgress(null);
      }
      installingRef.current = false;
    } finally {
      unlisten?.();
    }
  }, []);

  useEffect(() => {
    if (!isDesktop()) return;
    void getAppVersion().then(
      (v) => {
        if (mountedRef.current) setVersion(v);
      },
      () => {},
    );
    void runCheck(true);
    const id = window.setInterval(() => {
      void runCheck(true);
    }, UPDATE_CHECK_INTERVAL_MS);
    return () => {
      window.clearInterval(id);
    };
  }, [runCheck]);

  return {
    version,
    available,
    checking,
    checkedOnce,
    installing,
    progress,
    error,
    checkNow,
    installNow,
  };
}
