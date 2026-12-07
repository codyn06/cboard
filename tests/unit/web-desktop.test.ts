import { afterEach, describe, expect, it, vi } from "vitest";
import {
  checkForUpdate,
  createDesktopUpdaterStore,
  formatUpdatePercent,
  getAppVersion,
  getDesktopPrefs,
  installUpdate,
  isDesktop,
  onDesktopPrefsChanged,
  onUpdateProgress,
  setDesktopPrefs,
  type UpdateProgress,
} from "../../apps/web/src/lib/desktop.js";

const mockInvoke = vi.fn();
const mockListen = vi.fn();

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args) as unknown,
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: (...args: unknown[]) => mockListen(...args) as unknown,
}));

afterEach(() => {
  mockInvoke.mockReset();
  mockListen.mockReset();
  vi.unstubAllGlobals();
});

describe("desktop bridge in browser mode", () => {
  it("reports non-desktop and returns safe fallbacks without invoking Tauri", async () => {
    expect(isDesktop()).toBe(false);
    expect(await getDesktopPrefs()).toEqual({ unload_ui_on_close: false });
    expect(await setDesktopPrefs(true)).toEqual({ unload_ui_on_close: true });
    expect(await getAppVersion()).toBeNull();
    expect(await checkForUpdate()).toBeNull();
    await expect(installUpdate()).resolves.toBeUndefined();

    const unsubProgress = await onUpdateProgress(() => {});
    const unsubPrefs = await onDesktopPrefsChanged(() => {});
    unsubProgress();
    unsubPrefs();

    expect(mockInvoke).not.toHaveBeenCalled();
    expect(mockListen).not.toHaveBeenCalled();
  });

  it("formats download progress percentages safely", () => {
    expect(formatUpdatePercent(null)).toBeNull();
    expect(formatUpdatePercent({ downloaded: 50, total: null })).toBeNull();
    expect(formatUpdatePercent({ downloaded: 50, total: 0 })).toBeNull();
    expect(formatUpdatePercent({ downloaded: 25, total: 100 })).toBe(25);
    expect(formatUpdatePercent({ downloaded: 150, total: 100 })).toBe(100);
  });
});

describe("desktop bridge in Tauri runtime", () => {
  it("routes prefs, version, and updater IPC commands and event listeners", async () => {
    vi.stubGlobal("window", { __TAURI_INTERNALS__: {} });
    expect(isDesktop()).toBe(true);

    mockInvoke
      .mockResolvedValueOnce({ unload_ui_on_close: true })
      .mockResolvedValueOnce({ unload_ui_on_close: false })
      .mockResolvedValueOnce("0.2.0")
      .mockResolvedValueOnce({ version: "0.3.0", body: "Release notes" })
      .mockResolvedValueOnce(undefined);

    expect(await getDesktopPrefs()).toEqual({ unload_ui_on_close: true });
    expect(await setDesktopPrefs(false)).toEqual({ unload_ui_on_close: false });
    expect(await getAppVersion()).toBe("0.2.0");
    expect(await checkForUpdate()).toEqual({ version: "0.3.0", body: "Release notes" });
    await installUpdate();

    expect(mockInvoke).toHaveBeenNthCalledWith(1, "get_desktop_prefs");
    expect(mockInvoke).toHaveBeenNthCalledWith(2, "set_desktop_prefs", {
      unloadUiOnClose: false,
    });
    expect(mockInvoke).toHaveBeenNthCalledWith(3, "get_app_version");
    expect(mockInvoke).toHaveBeenNthCalledWith(4, "check_for_update");
    expect(mockInvoke).toHaveBeenNthCalledWith(5, "install_update");

    const unlistenProgress = vi.fn();
    const unlistenPrefs = vi.fn();
    mockListen
      .mockImplementationOnce((_event: string, cb: (e: { payload: unknown }) => void) => {
        cb({ payload: { downloaded: 512, total: 1024 } });
        return Promise.resolve(unlistenProgress);
      })
      .mockImplementationOnce((_event: string, cb: (e: { payload: unknown }) => void) => {
        cb({ payload: { unload_ui_on_close: true } });
        return Promise.resolve(unlistenPrefs);
      });

    const receivedProgress: unknown[] = [];
    const receivedPrefs: unknown[] = [];
    const stopProgress = await onUpdateProgress((p) => receivedProgress.push(p));
    const stopPrefs = await onDesktopPrefsChanged((p) => receivedPrefs.push(p));

    expect(mockListen).toHaveBeenNthCalledWith(1, "desktop-update-progress", expect.any(Function));
    expect(mockListen).toHaveBeenNthCalledWith(2, "desktop-prefs-changed", expect.any(Function));
    expect(receivedProgress).toEqual([{ downloaded: 512, total: 1024 }]);
    expect(receivedPrefs).toEqual([{ unload_ui_on_close: true }]);

    stopProgress();
    stopPrefs();
    expect(unlistenProgress).toHaveBeenCalledOnce();
    expect(unlistenPrefs).toHaveBeenCalledOnce();
  });
});

describe("desktop updater state machine", () => {
  it("swallows errors on silent checks and surfaces them on manual checks", async () => {
    const check = vi
      .fn<() => Promise<{ version: string; body: string | null } | null>>()
      .mockRejectedValueOnce(new Error("offline"))
      .mockRejectedValueOnce(new Error("signature mismatch"))
      .mockResolvedValueOnce(null);

    const store = createDesktopUpdaterStore({
      isDesktop: () => true,
      getAppVersion: () => Promise.resolve("0.1.0"),
      checkForUpdate: check,
      installUpdate: () => Promise.resolve(),
      onUpdateProgress: () => Promise.resolve(() => {}),
    });

    await store.initVersion();
    expect(store.getState().version).toBe("0.1.0");

    await store.runCheck(true);
    expect(store.getState().error).toBeNull();
    expect(store.getState().checking).toBe(false);

    await store.runCheck(false);
    expect(store.getState().error).toBe("signature mismatch");
    expect(store.getState().checking).toBe(false);

    await store.runCheck(false);
    expect(store.getState().error).toBeNull();
    expect(store.getState().checkedOnce).toBe(true);
    expect(store.getState().available).toBeNull();
  });

  it("tracks download progress, guards concurrent installs, and recovers cleanly on error", async () => {
    const progressHook: { emit?: (p: UpdateProgress) => void } = {};
    const unlisten = vi.fn();
    let rejectInstall!: (err: Error) => void;
    const install = vi.fn(
      () =>
        new Promise<void>((_resolve, reject) => {
          rejectInstall = reject;
        }),
    );

    const store = createDesktopUpdaterStore({
      isDesktop: () => true,
      getAppVersion: () => Promise.resolve("0.1.0"),
      checkForUpdate: () => Promise.resolve({ version: "0.2.0", body: "Notes" }),
      installUpdate: install,
      onUpdateProgress: (cb) => {
        progressHook.emit = cb;
        return Promise.resolve(unlisten);
      },
    });

    await store.runCheck(true);
    expect(store.getState().available?.version).toBe("0.2.0");

    const first = store.installNow();
    const second = store.installNow();
    await second;
    expect(install).toHaveBeenCalledTimes(1);
    expect(store.getState().installing).toBe(true);

    progressHook.emit?.({ downloaded: 50, total: 100 });
    expect(store.getState().progress).toEqual({ downloaded: 50, total: 100 });

    rejectInstall(new Error("UAC cancelled"));
    await first;

    expect(unlisten).toHaveBeenCalledOnce();
    expect(store.getState().installing).toBe(false);
    expect(store.getState().progress).toBeNull();
    expect(store.getState().error).toBe("UAC cancelled");
    expect(store.getState().available?.version).toBe("0.2.0");
  });

  it("resets installing and clears available when installUpdate resolves without restarting", async () => {
    const check = vi
      .fn<() => Promise<{ version: string; body: string | null } | null>>()
      .mockResolvedValueOnce({ version: "0.2.0", body: null })
      .mockResolvedValueOnce(null);

    const store = createDesktopUpdaterStore({
      isDesktop: () => true,
      getAppVersion: () => Promise.resolve("0.1.0"),
      checkForUpdate: check,
      installUpdate: () => Promise.resolve(),
      onUpdateProgress: () => Promise.resolve(() => {}),
    });

    await store.runCheck(true);
    expect(store.getState().available?.version).toBe("0.2.0");

    await store.installNow();
    expect(store.getState().installing).toBe(false);
    expect(store.getState().progress).toBeNull();
    expect(store.getState().available).toBeNull();
    expect(store.getState().error).toBeNull();

    // Subsequent checks must not be blocked after a no-restart resolution.
    await store.runCheck(false);
    expect(check).toHaveBeenCalledTimes(2);
  });
});
