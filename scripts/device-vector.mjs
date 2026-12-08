/* global process, console, Buffer */
// Throwaway: builds a deterministic cboard-device-v1 vector and proves device.js decrypts it.
// Usage: node scripts/device-vector.mjs <out.json>
import {
  createCipheriv,
  createPrivateKey,
  createPublicKey,
  diffieHellman,
  hkdfSync,
} from "node:crypto";
import { writeFileSync } from "node:fs";
import { decryptToken } from "./cboard-kit/device.js";
const SCHEME = "cboard-device-v1";
// PKCS8 DER prefix for a raw X25519 private key.
const priv = (hex) =>
  createPrivateKey({
    key: Buffer.concat([
      Buffer.from("302e020100300506032b656e04220420", "hex"),
      Buffer.from(hex, "hex"),
    ]),
    format: "der",
    type: "pkcs8",
  });
const pubRaw = (k) => Buffer.from(createPublicKey(k).export({ format: "jwk" }).x, "base64url");
const clientSk = "a8" + "ab".repeat(30) + "6b";
const serverSk = "c8" + "cd".repeat(30) + "4d";
const iv = Buffer.from("000102030405060708090a0b", "hex");
const token = "cbp_device_vector_0123456789";
const client = priv(clientSk),
  server = priv(serverSk);
const shared = diffieHellman({ privateKey: server, publicKey: createPublicKey(client) });
const key = Buffer.from(hkdfSync("sha256", shared, Buffer.alloc(0), SCHEME, 32));
const c = createCipheriv("aes-256-gcm", key, iv);
c.setAAD(Buffer.from(SCHEME));
const ct = Buffer.concat([c.update(token, "utf8"), c.final()]);
const blob = Buffer.concat([pubRaw(server), iv, ct, c.getAuthTag()]).toString("base64url");
if (decryptToken(client, blob) !== token) throw new Error("device.js did not decrypt the vector");
writeFileSync(
  process.argv[2],
  JSON.stringify(
    {
      scheme: SCHEME,
      client_secret_hex: clientSk,
      client_public_b64url: pubRaw(client).toString("base64url"),
      server_secret_hex: serverSk,
      iv_hex: iv.toString("hex"),
      token,
      encrypted_token: blob,
      generator:
        "node scripts/device-vector.mjs; asserted with scripts/cboard-kit/device.js decryptToken",
    },
    null,
    2,
  ) + "\n",
);
console.log("ok", blob.length);
