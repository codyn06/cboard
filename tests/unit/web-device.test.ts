import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  afterSignInPath,
  approveFailure,
  forgetCode,
  lookupProblem,
  normalizeCode,
  rememberCode,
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

  it("offers read-only scopes to viewers and the three graph scopes to writers", () => {
    expect(scopesForRole("viewer")).toEqual(["graph:read"]);
    for (const role of ["owner", "admin", "editor"] as const) {
      expect(scopesForRole(role)).toEqual(["graph:read", "graph:contribute", "graph:context"]);
    }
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
    vi.stubGlobal("sessionStorage", {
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

  it("does not throw when storage is unavailable", () => {
    const boom = () => {
      throw new Error("blocked");
    };
    vi.stubGlobal("sessionStorage", { getItem: boom, setItem: boom, removeItem: boom });
    expect(() => {
      rememberCode("ABCD-EFGH");
      forgetCode();
    }).not.toThrow();
    expect(afterSignInPath()).toBe("/");
  });
});
