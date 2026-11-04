/// <reference types="vite/client" />

declare module "*.css";

interface ImportMetaEnv {
  /** "1" exposes window.__cboardBoard (tests and measurements); set only when building for them. */
  readonly VITE_CBOARD_TEST_HOOK?: string;
}
