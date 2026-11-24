import { lazy, Suspense } from "react";
import { createRoot } from "react-dom/client";
import { AppShell } from "./shell/AppShell.js";
import { initTheme } from "./lib/theme.js";
import "./shell/tokens.css";

initTheme();

// `/legacy` keeps the old evidence workspace. It loads separately, with its own global
// stylesheet, so those element rules never reach the app shell.
const Legacy = lazy(async () => {
  await import("./styles.css");
  const { App } = await import("./ui/App.js");
  return { default: App };
});

// `/auth/callback` finishes a Supabase sign-in (#29); it loads the auth library on demand.
const AuthCallback = lazy(async () => ({
  default: (await import("./shell/AuthCallback.js")).AuthCallback,
}));

// `/device` approves a terminal login (#132).
const DevicePage = lazy(async () => ({
  default: (await import("./device/DevicePage.js")).DevicePage,
}));

// `/oauth/consent` approves an MCP client's OAuth request (#34).
const ConsentPage = lazy(async () => ({
  default: (await import("./oauth/ConsentPage.js")).ConsentPage,
}));

const root = document.getElementById("root");
if (!root) throw new Error("#root missing");
const path = window.location.pathname;
createRoot(root).render(
  path.startsWith("/legacy") ? (
    <Suspense fallback={null}>
      <Legacy />
    </Suspense>
  ) : path === "/auth/callback" ? (
    <Suspense fallback={null}>
      <AuthCallback />
    </Suspense>
  ) : path === "/device" ? (
    <Suspense fallback={null}>
      <DevicePage />
    </Suspense>
  ) : path === "/oauth/consent" ? (
    <Suspense fallback={null}>
      <ConsentPage />
    </Suspense>
  ) : (
    <AppShell />
  ),
);
