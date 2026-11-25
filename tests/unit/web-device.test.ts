import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  afterSignInPath,
  approveFailure,
  forgetCode,
  lookupProblem,
  normalizeCode,
  recalledCode,
  rememberCode,
  SCOPE_LABEL,
  scopesForRole,
} from "../../apps/web/src/device/code.js";
import { ApiError } from "../../apps/web/src/lib/http.js";

describe("device code helpers", () => {
  it("normalizes typed codes and rejects impossible ones", () => {
    expect(normalizeCode("abcd-efgh")).toBe("ABCD-EFGH");
    expect(normalizeCode(" abcd efgh ")).toBe("ABCD-EFGH");
    expect(normalizeCode("ABCDEFGH")).toBe("ABCD-EFGH");
    expect(normalizeCode("ABCD-EFG")).toBeNull();
    expect(normalizeCode("ABCD-EFG0")).toBeNull();
    expect(normalizeCode(null)).toBeNull();
  });

  it("offers read scopes to viewers and all five scopes to writers", () => {
    expect(scopesForRole("viewer")).toEqual(["graph:read", "board:read"]);
    for (const role of ["owner", "admin", "editor"] as const) {
      expect(scopesForRole(role)).toEqual([
        "graph:read",
        "graph:contribute",
        "graph:context",
        "board:read",
        "board:write",
      ]);
    }
    expect(SCOPE_LABEL["board:write"]).toBeTruthy();
  });

  it("explains each unusable code status", () => {
    const at = "2030-01-01T00:00:00Z";
    expect(lookupProblem({ user_code: "ABCD-EFGH", status: "pending", expires_at: at })).toBeNull();
    for (const status of ["expired", "approved", "consumed", "denied"] as const) {
      expect(lookupProblem({ user_code: "ABCD-EFGH", status, expires_at: at })).toMatch(/terminal/);
    }
  });

  it("tells the person how to clear the 25-token cap", () => {
    expect(approveFailure(new ApiError(409, "CONFLICT", "x"))).toMatch(/Agent tokens/);
    expect(approveFailure(new ApiError(403, "FORBIDDEN", "x"))).toMatch(/role/);
  });
});

describe("pending code storage", () => {
  const store = new Map<string, string>();
  beforeEach(() => {
    store.clear();
    vi.stubGlobal("localStorage", {
      getItem: (k: string) => store.get(k) ?? null,
      setItem: (k: string, v: string) => store.set(k, v),
      removeItem: (k: string) => store.delete(k),
    });
  });
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("resumes /device with the remembered code, then forgets it", () => {
    expect(afterSignInPath()).toBe("/");
    rememberCode("ABCD-EFGH");
    expect(afterSignInPath()).toBe("/device?code=ABCD-EFGH");
    forgetCode();
    expect(afterSignInPath()).toBe("/");
  });

  it("expires with the code and stores no token (#155)", () => {
    const t0 = 1_000_000;
    rememberCode("ABCD-EFGH", undefined, t0);
    expect(recalledCode(t0 + 599_000)).toBe("ABCD-EFGH");
    expect(recalledCode(t0 + 600_000)).toBeNull();
    expect(store.size).toBe(0); // the expired entry is removed when read
    // The server's expiry, when known, replaces the assumed lifetime.
    rememberCode("ABCD-EFGH", new Date(t0 + 60_000).toISOString(), t0);
    expect(recalledCode(t0 + 59_000)).toBe("ABCD-EFGH");
    expect(recalledCode(t0 + 61_000)).toBeNull();
    rememberCode("ABCD-EFGH", undefined, t0);
    expect([...store.values()].join()).toMatch(/^\{"code":"ABCD-EFGH","exp":\d+\}$/);
  });

  it("does not throw when storage is unavailable", () => {
    const boom = () => {
      throw new Error("blocked");
    };
    vi.stubGlobal("localStorage", { getItem: boom, setItem: boom, removeItem: boom });
    expect(() => {
      rememberCode("ABCD-EFGH");
      forgetCode();
    }).not.toThrow();
    expect(afterSignInPath()).toBe("/");
  });
});
