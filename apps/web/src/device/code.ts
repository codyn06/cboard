import { ApiError, type DeviceLookup, type MemberRole, type TokenScope } from "../lib/http.js";
import { CONSENT_SCOPES, canWrite } from "../oauth/consent.js";

/** Same alphabet and length as the server (packages/api/src/devices.ts): no I, O, 0 or 1. */
const CODE = /^[A-HJ-NP-Z2-9]{8}$/;
// One shared key: with several tabs, the last-started device login wins on resume.
const KEY = "cboard.device.code";

/** `abcd-efgh` or ` ABCD EFGH ` -> `ABCD-EFGH`; null when it cannot be a user code. */
export function normalizeCode(raw: string | null | undefined): string | null {
  const plain = (raw ?? "").toUpperCase().replace(/[\s-]/g, "");
  return CODE.test(plain) ? `${plain.slice(0, 4)}-${plain.slice(4)}` : null;
}

/** Scopes a role may grant, and the default selection: all five for writers, read scopes for viewers. */
export function scopesForRole(role: MemberRole): TokenScope[] {
  return CONSENT_SCOPES.filter((s) => canWrite(role) || !s.write).map((s) => s.scope);
}

export const SCOPE_LABEL: Record<TokenScope, string> = Object.fromEntries(
  CONSENT_SCOPES.map((s) => [s.scope, s.label]),
) as Record<TokenScope, string>;

/** A device code lives 10 minutes on the server (DEVICE_TTL_SECONDS); this is the upper bound. */
const CODE_TTL_MS = 600_000;

/**
 * Remembers the code across a sign-in redirect, in localStorage so a sign-in finished in another
 * tab (an emailed link, a provider popup) can still resume it (#155). The entry carries the code
 * only (never a token) and expires with the code. Storage may be unavailable, so this never throws.
 * `expiresAt` is the server's expiry once known; before that the full lifetime is assumed.
 */
export function rememberCode(code: string, expiresAt?: string, now = Date.now()): void {
  const server = expiresAt ? Date.parse(expiresAt) : NaN;
  const exp = Number.isFinite(server) ? server : now + CODE_TTL_MS;
  try {
    localStorage.setItem(KEY, JSON.stringify({ code, exp }));
  } catch {
    /* storage blocked: the code is still in the address bar until the redirect */
  }
}

export function recalledCode(now = Date.now()): string | null {
  try {
    const raw = localStorage.getItem(KEY);
    if (raw === null) return null;
    const entry = JSON.parse(raw) as { code?: unknown; exp?: unknown };
    if (typeof entry.exp === "number" && entry.exp > now) {
      return normalizeCode(typeof entry.code === "string" ? entry.code : null);
    }
    localStorage.removeItem(KEY);
    return null;
  } catch {
    return null;
  }
}

export function forgetCode(): void {
  try {
    localStorage.removeItem(KEY);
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
