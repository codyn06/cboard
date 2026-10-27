/// <reference types="node" />
import { readFileSync } from "node:fs";
import { defineConfig } from "vite";

/**
 * For pen tests on real devices (a secure context is needed for getCoalescedEvents and
 * getPredictedEvents), CBOARD_DEV_CERT and CBOARD_DEV_KEY name an externally supplied
 * certificate and key. Both must be set; otherwise the default localhost HTTP server runs.
 */
const cert = process.env["CBOARD_DEV_CERT"];
const key = process.env["CBOARD_DEV_KEY"];

/** CBOARD_PORT_A (default 5274) sets this dev server's port; 5174 is never used. */
const port = Number(process.env["CBOARD_PORT_A"] ?? "5274");

export default defineConfig({
  // Vite 8's built-in Oxc transform handles TSX; no React plugin (no fast refresh needed).
  oxc: { jsx: { runtime: "automatic" } },
  // Excalidraw is hoisted to the root next to a different React; force this workspace's React 19.
  resolve: { dedupe: ["react", "react-dom"] },
  // Excalidraw's prod dist holds its fonts (window.EXCALIDRAW_ASSET_PATH = "/"), so they are
  // served locally instead of from its CDN fallback. Relative to this prototype's root.
  publicDir: "../../node_modules/@excalidraw/excalidraw/dist/prod",
  server: {
    port,
    strictPort: true,
    ...(cert && key
      ? { https: { cert: readFileSync(cert), key: readFileSync(key) }, host: true }
      : {}),
  },
});
