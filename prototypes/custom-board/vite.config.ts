/// <reference types="node" />
import { readFileSync } from "node:fs";
import { defineConfig } from "vite";

/**
 * Plain Vite, no plugins. The port comes from CBOARD_PORT_B (default 5275) and is strict.
 * For pen tests on real devices (secure context needed for getCoalescedEvents/
 * getPredictedEvents), CBOARD_DEV_CERT and CBOARD_DEV_KEY name an externally supplied
 * certificate and key; both must be set, otherwise the default HTTP server runs unchanged.
 */
const cert = process.env["CBOARD_DEV_CERT"];
const key = process.env["CBOARD_DEV_KEY"];
const port = Number(process.env["CBOARD_PORT_B"] ?? "5275");

export default defineConfig({
  server: {
    port,
    strictPort: true,
    ...(cert && key
      ? { https: { cert: readFileSync(cert), key: readFileSync(key) }, host: true }
      : {}),
  },
});
