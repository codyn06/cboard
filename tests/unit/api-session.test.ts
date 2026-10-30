import {
  csrfTokenFor,
  mintSession,
  serializeSessionCookie,
  sessionKeyFrom,
  verifySession,
} from "@cboard/api";
import { newId } from "@cboard/contracts";
import { describe, expect, it } from "vitest";

const key = sessionKeyFrom("k".repeat(40));
const principal = newId();

describe("dev session cookies", () => {
  it("API_session_roundtrip_and_expiry", () => {
    const now = new Date("2026-10-27T12:00:00Z");
    const minted = mintSession(key, principal, { now, ttlSeconds: 60 });
    expect(verifySession(key, minted.cookieValue, now)?.principal_id).toBe(principal);
    expect(verifySession(key, minted.cookieValue, new Date(now.getTime() + 59_000))).not.toBeNull();
    expect(verifySession(key, minted.cookieValue, new Date(now.getTime() + 60_000))).toBeNull();
    // Issued in the future beyond skew: refused.
    expect(verifySession(key, minted.cookieValue, new Date(now.getTime() - 120_000))).toBeNull();
  });

  it("API_session_rejects_wrong_key_and_malformed_values", () => {
    const minted = mintSession(key, principal);
    const wrong = sessionKeyFrom("z".repeat(40));
    expect(verifySession(wrong, minted.cookieValue)).toBeNull();
    for (const value of ["", "v1", "v1..", "v1.a.b.c", "x.y.z", `${minted.cookieValue}x`]) {
      expect(verifySession(key, value)).toBeNull();
    }
  });

  it("API_session_ttl_and_secret_bounds", () => {
    expect(() => sessionKeyFrom("short")).toThrow(/at least 32 bytes/);
    expect(() => mintSession(key, principal, { ttlSeconds: 0 })).toThrow();
    expect(() => mintSession(key, principal, { ttlSeconds: 90_000 })).toThrow();
  });

  it("API_csrf_token_is_bound_to_the_session", () => {
    const a = mintSession(key, principal);
    const b = mintSession(key, principal);
    expect(a.csrfToken).toBe(csrfTokenFor(key, a.claims.session_id));
    expect(a.csrfToken).not.toBe(b.csrfToken);
  });

  it("API_cookie_attributes", () => {
    const minted = mintSession(key, principal);
    const plain = serializeSessionCookie(minted, { secure: false });
    expect(plain).toContain("HttpOnly");
    expect(plain).toContain("SameSite=Strict");
    expect(plain).toContain("Path=/");
    expect(plain).not.toContain("Secure");
    expect(serializeSessionCookie(minted, { secure: true })).toContain("Secure");
  });
});
