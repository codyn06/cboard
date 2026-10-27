import { defineConfig } from "vite";

export default defineConfig({
  // Vite 8's built-in Oxc transform handles TSX; no React plugin (no fast refresh needed).
  oxc: { jsx: { runtime: "automatic" } },
  // Excalidraw is hoisted to the root next to a different React; force this workspace's React 19.
  resolve: { dedupe: ["react", "react-dom"] },
  // Excalidraw's prod dist holds its fonts (window.EXCALIDRAW_ASSET_PATH = "/"), so they are
  // served locally instead of from its CDN fallback. Relative to this prototype's root.
  publicDir: "../../node_modules/@excalidraw/excalidraw/dist/prod",
});
