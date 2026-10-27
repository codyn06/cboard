import { createServer } from "vite";
import process from "node:process";

const [root, rawPort] = process.argv.slice(2);
const port = Number(rawPort);
if (!root || !Number.isInteger(port) || port < 1 || port > 65535) {
  throw new Error("Usage: node tests/browser/serve.js <prototype-root> <port>");
}

// Browser tests measure one source snapshot. A build or editor save must not cause
// Vite to reload the page in the middle of a pending measurement (WB-04, WB-12).
// Normal workspace Vite commands retain their development watcher and HMR.
const server = await createServer({
  root,
  server: { port, strictPort: true, watch: null, hmr: false },
});
let closing = false;
const close = async () => {
  if (closing) return;
  closing = true;
  await server.close();
};
process.once("SIGINT", () => {
  void close().catch((error) => {
    process.stderr.write(`${String(error)}\n`);
    process.exitCode = 1;
  });
});
process.once("SIGTERM", () => {
  void close().catch((error) => {
    process.stderr.write(`${String(error)}\n`);
    process.exitCode = 1;
  });
});
await server.listen();
server.printUrls();
