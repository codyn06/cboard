import { describe, expect, it } from "vitest";
import {
  CONSENT_SCOPES,
  canWrite,
  consentPath,
  normalizeAuthorizationId,
  redirectAllowed,
} from "../../apps/web/src/oauth/consent.js";

describe("OAuth consent helpers (#34)", () => {
  it("accepts only plain authorization ids", () => {
    expect(normalizeAuthorizationId("abc12345-def")).toBe("abc12345-def");
    for (const bad of [
      null,
      undefined,
      "",
      "short",
      "has space 12345",
      "a/../b12345678",
      "x".repeat(129),
    ]) {
      expect(normalizeAuthorizationId(bad)).toBeNull();
    }
    expect(consentPath("abc12345")).toBe("/oauth/consent?authorization_id=abc12345");
  });
  it("follows only a redirect to the registered address", () => {
    const registered = "https://app.example.com/callback";
    expect(redirectAllowed(`${registered}?code=1&state=2`, registered)).toBe(true);
    expect(redirectAllowed("https://evil.example.com/callback?code=1", registered)).toBe(false);
    expect(redirectAllowed("https://app.example.com/other?code=1", registered)).toBe(false);
    expect(redirectAllowed("javascript:alert(1)", registered)).toBe(false);
    expect(redirectAllowed("nonsense", registered)).toBe(false);
  });
  it("offers the board scopes, and viewers lose only the write ones (#248)", () => {
    const offered = (role: "viewer" | "editor") =>
      CONSENT_SCOPES.filter((s) => canWrite(role) || !s.write).map((s) => s.scope);
    expect(offered("editor")).toEqual(expect.arrayContaining(["board:read", "board:write"]));
    expect(offered("viewer")).toEqual(["graph:read", "board:read"]);
  });
  it("lets viewers read only", () => {
    expect(canWrite("viewer")).toBe(false);
    expect(canWrite("editor")).toBe(true);
  });
});
