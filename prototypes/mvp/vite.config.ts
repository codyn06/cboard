import { defineConfig } from "vite";

// Single-origin setup: server/client-host.ts runs Vite in middleware mode on the API port.
export default defineConfig({
  // Vite 8's built-in Oxc transform handles TSX; no React plugin (no fast refresh needed).
  oxc: { jsx: { runtime: "automatic" } },
  // Excalidraw is hoisted to the root next to a different React; force this workspace's React 19.
  resolve: { dedupe: ["react", "react-dom"] },
  // Excalidraw's fonts are served from "/" (window.EXCALIDRAW_ASSET_PATH) instead of its CDN.
  publicDir: "../../node_modules/@excalidraw/excalidraw/dist/prod",
  build: { outDir: "dist", emptyOutDir: true, chunkSizeWarningLimit: 6000 },
});
