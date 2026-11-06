/* global process, console */
// PostgreSQL SCRAM-SHA-256 password verifier (RFC 5802 / RFC 7677), so setup SQL never carries a
// plaintext password. Format: SCRAM-SHA-256$<iterations>:<b64 salt>$<b64 StoredKey>:<b64 ServerKey>
// CLI: the password is read from stdin (never from argv) and only the verifier is printed.
import { createHash, createHmac, pbkdf2Sync, randomBytes } from "node:crypto";
import { fileURLToPath } from "node:url";

const hmac = (key, data) => createHmac("sha256", key).update(data).digest();

/** @param {string} password @param {{ salt?: Buffer, iterations?: number }} [options] */
export function scramVerifier(password, options = {}) {
  if (typeof password !== "string" || password.length === 0) {
    throw new Error("password must be a non-empty string");
  }
  // SASLprep is the identity for printable ASCII; refuse anything else rather than mis-normalise.
  if (!/^[\x21-\x7e]+$/.test(password)) {
    throw new Error("password must be printable ASCII without spaces");
  }
  const salt = options.salt ?? randomBytes(16);
  const iterations = options.iterations ?? 4096;
  const salted = pbkdf2Sync(password, salt, iterations, 32, "sha256");
  const clientKey = hmac(salted, "Client Key");
  const storedKey = createHash("sha256").update(clientKey).digest();
  const serverKey = hmac(salted, "Server Key");
  return `SCRAM-SHA-256$${iterations}:${salt.toString("base64")}$${storedKey.toString("base64")}:${serverKey.toString("base64")}`;
}

const VERIFIER = /^SCRAM-SHA-256\$\d+:[A-Za-z0-9+/]+=*\$[A-Za-z0-9+/]+=*:[A-Za-z0-9+/]+=*$/;
/** @param {string} value */
export function isScramVerifier(value) {
  return typeof value === "string" && VERIFIER.test(value);
}

if (process.argv[1] && fileURLToPath(import.meta.url) === process.argv[1]) {
  let input = "";
  process.stdin.setEncoding("utf8");
  for await (const chunk of process.stdin) input += chunk;
  console.log(scramVerifier(input.replace(/\r?\n$/, "")));
}
