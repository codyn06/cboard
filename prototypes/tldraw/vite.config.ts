import { defineConfig } from "vite";

/**
 * No React plugin: Vite 8's built-in Oxc transform compiles JSX with the automatic runtime.
 * tldraw is hoisted to the repo root next to an older React, so dedupe pins every import of
 * react/react-dom to this workspace's React 19.
 */
export default defineConfig({
  oxc: { jsx: { runtime: "automatic" } },
  resolve: { dedupe: ["react", "react-dom"] },
});
