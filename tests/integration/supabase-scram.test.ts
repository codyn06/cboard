import { createHash, createHmac } from "node:crypto";
import pg from "pg";
import { describe, expect, it } from "vitest";
import { isScramVerifier, scramVerifier } from "../../scripts/supabase/scram.js";

const hmac = (key: Buffer, data: string) => createHmac("sha256", key).update(data).digest();

function parts(verifier: string) {
  const match = /^SCRAM-SHA-256\$(\d+):([^$]+)\$([^:]+):(.+)$/.exec(verifier);
  if (!match) throw new Error("not a verifier");
  return {
    iterations: Number(match[1]),
    salt: Buffer.from(match[2] ?? "", "base64"),
    stored: Buffer.from(match[3] ?? "", "base64"),
    server: Buffer.from(match[4] ?? "", "base64"),
  };
}

describe("scramVerifier", () => {
  // RFC 7677 section 3 example exchange (user "user", password "pencil"). The disposable
  // cluster uses trust auth, so a real SCRAM login is not possible; the RFC vector is the proof.
  it("reproduces the RFC 7677 server signature and client proof", () => {
    const verifier = scramVerifier("pencil", {
      salt: Buffer.from("W22ZaJ0SNY7soEsUEjb6gQ==", "base64"),
    });
    const { iterations, stored, server } = parts(verifier);
    expect(iterations).toBe(4096);
    const authMessage =
      "n=user,r=rOprNGfwEbeRWgbNEkqO," +
      "r=rOprNGfwEbeRWgbNEkqO%hvYDpWUa2RaTCAfuxFIlj)hNlF$k0," +
      "s=W22ZaJ0SNY7soEsUEjb6gQ==,i=4096,c=biws," +
      "r=rOprNGfwEbeRWgbNEkqO%hvYDpWUa2RaTCAfuxFIlj)hNlF$k0";
    expect(hmac(server, authMessage).toString("base64")).toBe(
      "6rriTRBi23WpRR/wtup+mMhUZUn/dB5nLTJRsjl95G4=",
    );
    // ClientProof = ClientKey XOR HMAC(StoredKey, AuthMessage); StoredKey = SHA256(ClientKey).
    const proof = Buffer.from("dHzbZapWIk4jUhN+Ute9ytag9zjfMHgsqmmiz7AndVQ=", "base64");
    const signature = hmac(stored, authMessage);
    const clientKey = Buffer.from(proof.map((byte, i) => byte ^ (signature[i] ?? 0)));
    expect(createHash("sha256").update(clientKey).digest().equals(stored)).toBe(true);
  });

  it("uses a fresh 16-byte salt each time and accepts only its own format", () => {
    const a = scramVerifier("correct-horse");
    const b = scramVerifier("correct-horse");
    expect(a).not.toBe(b);
    expect(parts(a).salt).toHaveLength(16);
    expect(isScramVerifier(a)).toBe(true);
    expect(isScramVerifier("plaintext")).toBe(false);
    expect(() => scramVerifier("")).toThrow();
  });

  it("is stored verbatim by PostgreSQL as a SCRAM secret", async () => {
    const url = process.env["CBOARD_PG_ADMIN_URL"];
    if (!url) throw new Error("CBOARD_PG_ADMIN_URL is required");
    const admin = new pg.Client({ connectionString: url });
    await admin.connect();
    const role = "cboard_sb_scram_probe";
    const verifier = scramVerifier("probe-password");
    try {
      await admin.query(`DROP ROLE IF EXISTS ${role}`);
      await admin.query(`CREATE ROLE ${role} LOGIN PASSWORD '${verifier}'`);
      const { rows } = await admin.query<{ rolpassword: string }>(
        "SELECT rolpassword FROM pg_authid WHERE rolname = $1",
        [role],
      );
      expect(rows[0]?.rolpassword).toBe(verifier);
    } finally {
      await admin.query(`DROP ROLE IF EXISTS ${role}`);
      await admin.end();
    }
  });
});
