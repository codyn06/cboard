/// <reference types="vite/client" />

/** Side-effect stylesheet imports are bundled by Vite. */
declare module "*.css";

interface Window {
  /** Where Excalidraw loads its fonts from; served locally by vite.config.ts publicDir. */
  EXCALIDRAW_ASSET_PATH?: string | string[];
}
