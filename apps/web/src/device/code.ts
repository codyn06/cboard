import { ApiError, type DeviceLookup, type MemberRole, type TokenScope } from "../lib/http.js";

/** Same alphabet and length as the server (packages/api/src/devices.ts): no I, O, 0 or 1. */
const CODE = /^[A-HJ-NP-Z2-9]{8}$/;
const KEY = "cboard.device.code";

/** `abcd-efgh` or ` ABCD EFGH ` -> `ABCD-EFGH`; null when it cannot be a user code. */
export function normalizeCode(raw: string | null | undefined): string | null {
  const plain = (raw ?? "").toUpperCase().replace(/[\s-]/g, "");
  return CODE.test(plain) ? `${plain.slice(0, 4)}-${plain.slice(4)}` : null;
}

/** Scopes the server grants for a role (writers get contribute and context; viewers read only). */
export function scopesForRole(role: MemberRole): TokenScope[] {
  return role === "viewer" ? ["graph:read"] : ["graph:read", "graph:contribute", "graph:context"];
}

export const SCOPE_LABEL: Partial<Record<TokenScope, string>> = {
  "graph:read": "Read the project graph",
  "graph:contribute": "Submit graph contributions",
  "graph:context": "Sync code context",
};

/** Remembers the code across a sign-in redirect; storage may be unavailable, so it never throws. */
export function rememberCode(code: string): void {
  try {
    sessionStorage.setItem(KEY, code);
  } catch {
    /* storage blocked: the code is still in the address bar until the redirect */
  }
}

export function recalledCode(): string | null {
  try {
    return normalizeCode(sessionStorage.getItem(KEY));
  } catch {
    return null;
  }
}

export function forgetCode(): void {
  try {
    sessionStorage.removeItem(KEY);
  } catch {
    /* nothing to clear */
  }
}

/** Where to go after sign-in: back to the device page when a code is waiting, else home. */
export function afterSignInPath(): string {
  const code = recalledCode();
  return code ? `/device?code=${code}` : "/";
}

/** Plain-language text for a code that cannot be approved, or null when it can. */
export function lookupProblem(lookup: DeviceLookup): string | null {
  switch (lookup.status) {
    case "pending":
      return null;
    case "expired":
      return "This code has expired. Run the command in your terminal again to get a new one.";
    case "approved":
    case "consumed":
      return "This code was already used. Run the command in your terminal again if you need a new one.";
    case "denied":
      return "This code was denied. Run the command in your terminal again to start over.";
  }
}

export function lookupFailure(e: unknown): string {
  if (e instanceof ApiError) {
    if (e.status === 404)
      return "No sign-in request matches that code. Check it against your terminal.";
    if (e.status === 429) return "Too many wrong codes. Wait a few minutes, then try again.";
    if (e.status === 410) return "This code has expired. Run the command in your terminal again.";
  }
  return e instanceof Error ? e.message : String(e);
}

export function approveFailure(e: unknown): string {
  if (e instanceof ApiError) {
    if (e.status === 403) return "Your role in that project does not allow this access.";
    if (e.status === 409 || e.code === "CONFLICT") {
      return "You have the maximum of 25 active tokens. Revoke one in Agent tokens, then try again.";
    }
    if (e.status === 410)
      return "This code has expired or was already used. Run the command in your terminal again.";
    if (e.status === 404) return "No sign-in request matches that code.";
    if (e.status === 429) return "Too many attempts. Wait a few minutes, then try again.";
  }
  return e instanceof Error ? e.message : String(e);
}
