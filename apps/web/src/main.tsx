import { lazy, Suspense } from "react";
import { createRoot } from "react-dom/client";
import { AppShell } from "./shell/AppShell.js";

// `/legacy` keeps the old evidence workspace. It loads separately, with its own global
// stylesheet, so those element rules never reach the app shell.
const Legacy = lazy(async () => {
  await import("./styles.css");
  const { App } = await import("./ui/App.js");
  return { default: App };
});

const root = document.getElementById("root");
if (!root) throw new Error("#root missing");
createRoot(root).render(
  window.location.pathname.startsWith("/legacy") ? (
    <Suspense fallback={null}>
      <Legacy />
    </Suspense>
  ) : (
    <AppShell />
  ),
);
