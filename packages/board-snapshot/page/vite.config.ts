/// <reference types="node" />
import { cpSync } from "node:fs";
import { createRequire } from "node:module";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { defineConfig, type Plugin } from "vite";

const here = dirname(fileURLToPath(import.meta.url));
const outDir = resolve(here, "../dist/page");

/** Copies Excalidraw's fonts beside the page so font inlining never reaches its CDN. */
function excalidrawFonts(): Plugin {
  const require = createRequire(import.meta.url);
  const fonts = join(dirname(require.resolve("@excalidraw/excalidraw")), "fonts");
  return {
    name: "cboard-snapshot-fonts",
    writeBundle() {
      cpSync(fonts, join(outDir, "fonts"), { recursive: true });
    },
  };
}

export default defineConfig({
  root: here,
  base: "/",
  logLevel: "warn",
  build: { outDir, emptyOutDir: true, chunkSizeWarningLimit: 8000 },
  resolve: { dedupe: ["react", "react-dom"] },
  plugins: [excalidrawFonts()],
});
