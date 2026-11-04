/* global process, console */
// `npm run dev:lan`: `npm run dev` reachable from a tablet or phone on the same Wi-Fi, over
// HTTPS (the board needs a secure context for crypto.subtle). Development only.
//
// - Creates a private local CA and a server certificate for this machine's LAN address in
//   .local/lan-tls/ (ignored by git) with OpenSSL; the CA key never leaves that folder.
// - Serves only the CA certificate over plain HTTP on CBOARD_LAN_CA_PORT (default 5395) so the
//   device can install and trust it; a certificate is public data.
// - Runs scripts/dev.js with Vite on 0.0.0.0 over HTTPS and the LAN origin allowed. The API
//   itself stays on 127.0.0.1; the device reaches it only through Vite's proxy. Signing in
//   still needs the dev mint token.
//
// Overrides: CBOARD_LAN_IP (address to certify), CBOARD_OPENSSL (path to openssl).
import { execFileSync, spawn } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { networkInterfaces } from "node:os";
import { join } from "node:path";
import { loadEnvFile } from "node:process";

if (existsSync(".env")) loadEnvFile(".env");
const webPort = process.env.CBOARD_WEB_PORT ?? "5393";
const caPort = Number(process.env.CBOARD_LAN_CA_PORT ?? "5395");
const dir = join(".local", "lan-tls");

const isPrivate = (ip) =>
  /^10\./.test(ip) || /^192\.168\./.test(ip) || /^172\.(1[6-9]|2\d|3[01])\./.test(ip);
function lanAddress() {
  if (process.env.CBOARD_LAN_IP) return process.env.CBOARD_LAN_IP;
  const candidates = Object.entries(networkInterfaces()).flatMap(([name, addresses]) =>
    (addresses ?? [])
      .filter((a) => a.family === "IPv4" && !a.internal && isPrivate(a.address))
      .map((a) => ({ name, address: a.address })),
  );
  // Prefer Wi-Fi/WLAN adapters over virtual ones (VirtualBox, Hyper-V, WSL).
  const wifi = candidates.find((c) => /wi-?fi|wlan|wireless/i.test(c.name));
  const pick = wifi ?? candidates.find((c) => !/virtual|vethernet|wsl|vbox/i.test(c.name));
  if (!pick) throw new Error("No private LAN IPv4 address found; set CBOARD_LAN_IP");
  return pick.address;
}

function opensslPath() {
  const options = [
    process.env.CBOARD_OPENSSL,
    "C:/Program Files/Git/usr/bin/openssl.exe",
    "C:/Program Files/Git/ucrt64/bin/openssl.exe",
    "openssl",
  ].filter(Boolean);
  for (const candidate of options) {
    try {
      execFileSync(candidate, ["version"], { stdio: "ignore" });
      return candidate;
    } catch {
      // try the next one
    }
  }
  throw new Error("OpenSSL not found; install Git for Windows or set CBOARD_OPENSSL");
}

function ensureCertificates(ip) {
  mkdirSync(dir, { recursive: true });
  const file = (name) => join(dir, name);
  const openssl = opensslPath();
  const run = (args) => execFileSync(openssl, args, { stdio: "ignore" });
  if (!existsSync(file("ca.key")) || !existsSync(file("ca.crt"))) {
    writeFileSync(
      file("ca.cnf"),
      [
        "[req]",
        "distinguished_name=dn",
        "x509_extensions=ca",
        "prompt=no",
        "[dn]",
        "CN=cboard local development CA",
        "[ca]",
        "basicConstraints=critical,CA:TRUE,pathlen:0",
        "keyUsage=critical,keyCertSign,cRLSign",
        "subjectKeyIdentifier=hash",
        "",
      ].join("\n"),
    );
    run(["genrsa", "-out", file("ca.key"), "2048"]);
    run([
      "req",
      "-x509",
      "-new",
      "-key",
      file("ca.key"),
      "-sha256",
      "-days",
      "1825",
      "-config",
      file("ca.cnf"),
      "-out",
      file("ca.crt"),
    ]);
  }
  const stamp = file("server.ip");
  const current = existsSync(stamp) ? readFileSync(stamp, "utf8").trim() : "";
  if (current !== ip || !existsSync(file("server.crt")) || !existsSync(file("server.key"))) {
    writeFileSync(
      file("server.ext"),
      [
        "basicConstraints=CA:FALSE",
        "keyUsage=critical,digitalSignature,keyEncipherment",
        "extendedKeyUsage=serverAuth",
        `subjectAltName=IP:${ip},IP:127.0.0.1,DNS:localhost`,
        "",
      ].join("\n"),
    );
    run(["genrsa", "-out", file("server.key"), "2048"]);
    run([
      "req",
      "-new",
      "-key",
      file("server.key"),
      "-subj",
      "/CN=cboard dev server",
      "-out",
      file("server.csr"),
    ]);
    // 397 days: Apple platforms reject longer-lived server certificates.
    run([
      "x509",
      "-req",
      "-in",
      file("server.csr"),
      "-CA",
      file("ca.crt"),
      "-CAkey",
      file("ca.key"),
      "-CAcreateserial",
      "-days",
      "397",
      "-sha256",
      "-extfile",
      file("server.ext"),
      "-out",
      file("server.crt"),
    ]);
    writeFileSync(stamp, ip + "\n");
  }
  return { ca: file("ca.crt"), cert: file("server.crt"), key: file("server.key") };
}

const ip = lanAddress();
const tls = ensureCertificates(ip);
const caBytes = readFileSync(tls.ca);
const caServer = createServer((req, res) => {
  if (req.method === "GET" && req.url === "/cboard-dev-ca.crt") {
    res.writeHead(200, {
      "content-type": "application/x-x509-ca-cert",
      "content-disposition": 'attachment; filename="cboard-dev-ca.crt"',
    });
    res.end(caBytes);
    return;
  }
  res.writeHead(404).end();
});
caServer.listen(caPort, "0.0.0.0");

const lanOrigin = `https://${ip}:${webPort}`;
const localOrigin = `https://127.0.0.1:${webPort}`;
// Vite prints https://localhost as its "Local" link, so allow it too.
const extra = [
  process.env.CBOARD_WEB_EXTRA_ORIGINS,
  lanOrigin,
  localOrigin,
  `https://localhost:${webPort}`,
]
  .filter(Boolean)
  .join(",");
const child = spawn(process.execPath, ["scripts/dev.js"], {
  stdio: "inherit",
  windowsHide: true,
  env: {
    ...process.env,
    CBOARD_WEB_HOST: "0.0.0.0",
    CBOARD_WEB_TLS_CERT: tls.cert,
    CBOARD_WEB_TLS_KEY: tls.key,
    CBOARD_WEB_EXTRA_ORIGINS: extra,
  },
});
const stop = () => {
  caServer.close();
  child.kill("SIGTERM");
};
process.once("SIGINT", stop);
process.once("SIGTERM", stop);
child.once("exit", (code) => {
  caServer.close();
  process.exitCode = code ?? 0;
});

console.log(
  [
    "",
    "cboard dev:lan",
    `  Site (tablet/phone): ${lanOrigin}`,
    `  Site (this PC):      ${localOrigin}  (http://127.0.0.1:${webPort} is not served in this mode)`,
    `  CA certificate:      http://${ip}:${String(caPort)}/cboard-dev-ca.crt`,
    "  iPad/iPhone, once: open the CA link in Safari, allow the download, then Settings >",
    "  Profile Downloaded > Install; then Settings > General > About > Certificate Trust",
    '  Settings > enable full trust for "cboard local development CA".',
    "  Sign in with a dev:seed link, replacing its origin with the site address above.",
    "",
  ].join("\n"),
);
