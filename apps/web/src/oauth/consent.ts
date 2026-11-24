import type { MemberRole, TokenScope } from "../lib/http.js";

/** What Supabase puts in `?authorization_id=`. Anything else is refused before it reaches a request. */
const ID = /^[A-Za-z0-9_-]{8,128}$/;
// Same storage idea as the device code: kept across a sign-in redirect (even one finished in
// another tab), never a credential, expired after ten minutes.
const KEY = "cboard.oauth.consent";
const TTL_MS = 600_000;

export function normalizeAuthorizationId(raw: string | null | undefined): string | null {
  return raw !== null && raw !== undefined && ID.test(raw) ? raw : null;
}

export const consentPath = (id: string) =>
  `/oauth/consent?authorization_id=${encodeURIComponent(id)}`;

export function rememberConsent(id: string, now = Date.now()): void {
  try {
    localStorage.setItem(KEY, JSON.stringify({ id, exp: now + TTL_MS }));
  } catch {
    /* storage blocked: the id stays in the address bar until the redirect */
  }
}

export function recalledConsent(now = Date.now()): string | null {
  try {
    const raw = localStorage.getItem(KEY);
    if (raw === null) return null;
    const entry = JSON.parse(raw) as { id?: unknown; exp?: unknown };
    if (typeof entry.exp === "number" && entry.exp > now) {
      return normalizeAuthorizationId(typeof entry.id === "string" ? entry.id : null);
    }
    localStorage.removeItem(KEY);
    return null;
  } catch {
    return null;
  }
}

export function forgetConsent(): void {
  try {
    localStorage.removeItem(KEY);
  } catch {
    /* nothing to clear */
  }
}

/** Scopes an OAuth connection can carry, labelled as in the token dialog. Viewers get read only (the server enforces it too). */
export const CONSENT_SCOPES: { scope: TokenScope; label: string; write: boolean }[] = [
  { scope: "graph:read", label: "Read the project graph", write: false },
  { scope: "graph:contribute", label: "Submit graph contributions", write: true },
  { scope: "graph:context", label: "Sync code context", write: true },
  { scope: "board:read", label: "Read boards", write: false },
  { scope: "board:write", label: "Edit the AI board", write: true },
];

export const canWrite = (role: MemberRole) => role !== "viewer";

/**
 * The page only follows a redirect that starts at the redirect URI Supabase reported for this
 * request, so a tampered response cannot send the browser anywhere else.
 */
export function redirectAllowed(redirectUrl: string, registered: string): boolean {
  try {
    const target = new URL(redirectUrl);
    const base = new URL(registered);
    return (
      target.protocol === base.protocol &&
      target.host === base.host &&
      target.pathname === base.pathname &&
      !["javascript:", "data:", "vbscript:"].includes(target.protocol)
    );
  } catch {
    return false;
  }
}
