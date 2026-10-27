/**
 * Source identity normalization. packages/postgres/migrations/003_source_identities.sql
 * defines cboard_normalize_identity() with the same rules; tests/fixtures/identity-vectors.json
 * is the shared parity and idempotence oracle. Identity normalization is NOT outbound-fetch
 * security: it never decides whether a URL may be fetched. To keep PL/pgSQL exact, nothing
 * here uses the URL class or locale-sensitive case folding: whitespace trimming is ASCII
 * [ \t\r\n\f\v], lowercasing is A-Z only, and URLs are parsed with an explicit regex.
 * Any change must change both sides and the vectors.
 *
 * DOI: trim; strip `doi:` or a doi.org URL prefix (case-insensitive); percent-decode exactly
 *   once (invalid escape, invalid UTF-8 or a decoded NUL -> null); ASCII-lowercase; require
 *   ^10\.[0-9]{4,9}/ plus a non-empty suffix; then re-encode `%` and ASCII whitespace as
 *   lowercase %XX so the canonical form is stable: normalize(normalize(x)) === normalize(x).
 * arXiv: see normalizeArxiv. URL: see normalizeUrl.
 */

export type IdentityScheme = "doi" | "arxiv" | "url";

/**
 * Inputs longer than this (in code points; 8192 is accepted, 8193 is not) are invalid in
 * every scheme; bounds regex work on adversarial input. SQL length() also counts code points.
 */
const MAX_INPUT_CHARS = 8192;

const WS_EDGE = /^[ \t\r\n\f\v]+|[ \t\r\n\f\v]+$/g;

function trim(raw: string): string {
  return raw.replace(WS_EDGE, "");
}

function asciiLower(s: string): string {
  return s.replace(/[A-Z]/g, (c) => String.fromCharCode(c.charCodeAt(0) + 32));
}

function normalizeDoi(raw: string): string | null {
  let v = trim(raw).replace(/^(?:doi:|https?:\/\/(?:dx\.)?doi\.org\/)/i, "");
  try {
    v = decodeURIComponent(v);
  } catch {
    return null;
  }
  if (v.includes("\0")) return null;
  try {
    encodeURIComponent(v);
  } catch {
    return null; // lone surrogate
  }
  v = asciiLower(v);
  if (!/^10\.[0-9]{4,9}\/[\s\S]+$/.test(v)) return null;
  return v
    .replace(/%/g, "%25")
    .replace(/ /g, "%20")
    .replace(/\t/g, "%09")
    .replace(/\n/g, "%0a")
    .replace(/\r/g, "%0d")
    .replace(/\f/g, "%0c")
    .replace(/\v/g, "%0b");
}

function normalizeArxiv(raw: string): string | null {
  const v = trim(raw)
    .replace(/^(?:arxiv:|https?:\/\/(?:www\.)?arxiv\.org\/(?:abs|pdf)\/)/i, "")
    .replace(/\.pdf$/i, "")
    .replace(/v[0-9]+$/, "");
  if (/^[0-9]{4}\.[0-9]{4,5}$/.test(v)) return v;
  const old = /^([A-Za-z-]+)(\.[A-Z]{2})?\/([0-9]{7})$/.exec(v);
  return old ? `${asciiLower(old[1] ?? "")}${old[2] ?? ""}/${old[3] ?? ""}` : null;
}

/** WHATWG path percent-encode set additions beyond controls, space, `"`, `<`, `>`. */
const PATH_EXTRA = "^`{}";
/** WHATWG special-query percent-encode set addition (http/https). */
const QUERY_EXTRA = "'";

/**
 * Percent-encodes, as UTF-8 with uppercase hex, ASCII controls, space, `"`, `<`, `>`, the
 * `extra` characters and every non-ASCII character, as WHATWG URL serialization does for the
 * path or special query. Existing %XX escapes are left untouched (hex case is not
 * normalized, as in WHATWG), so the function is idempotent.
 */
function encodeUrlPart(s: string, extra: string): string | null {
  let out = "";
  for (const ch of s) {
    const cp = ch.codePointAt(0) ?? 0;
    if (cp <= 0x20 || cp === 0x7f || ch === '"' || ch === "<" || ch === ">" || extra.includes(ch)) {
      out += `%${cp.toString(16).toUpperCase().padStart(2, "0")}`;
    } else if (cp > 0x7f) {
      try {
        out += encodeURIComponent(ch);
      } catch {
        return null; // lone surrogate
      }
    } else {
      out += ch;
    }
  }
  return out;
}

/**
 * http/https absolute URL -> lowercase scheme and host, default port dropped, fragment
 * dropped, empty path -> "/", userinfo dropped (credentials are not part of a resource's
 * identity and must not be stored), IPv6 literals kept bracketed and lowercased. Path and
 * query are kept (percent-encoded as WHATWG serializes them). Non-ASCII hosts are
 * unsupported (null): IDNA/punycode mapping cannot be reproduced identically in SQL, so a
 * caller holding an IDN must map it to its xn-- form first; legacy rows with such hosts are
 * reported invalid by migration 003 rather than skipped.
 *
 * Credentials never enter the identity, and identity equality never authorizes fetching
 * with credentials; callers must keep raw locators with userinfo out of diagnostics/logs.
 *
 * Known, deliberate differences from WHATWG serialization (each can only split one resource
 * into two identities, never merge two resources): dot segments (`/a/../b`) are not
 * resolved; `\` is not treated as `/` (in the authority it makes the URL invalid); IPv4
 * shorthand (`0x7f.1`) and host percent-escapes are kept verbatim, not canonicalized.
 */
function normalizeUrl(raw: string): string | null {
  // WHATWG removes ASCII tab and newline anywhere in the input.
  const v = trim(raw).replace(/[\t\n\r]/g, "");
  const m = /^(https?):\/\/([^/?#]*)([^?#]*)(\?[^#]*)?(#[\s\S]*)?$/i.exec(v);
  if (!m) return null;
  const scheme = asciiLower(m[1] ?? "");
  const authority =
    /^(?:[^@]*@)*(\[[0-9A-Fa-f:.]+\]|[A-Za-z0-9._~!$&'()*+,;=%-]+)(:([0-9]{0,5}))?$/.exec(
      m[2] ?? "",
    );
  if (!authority) return null;
  const host = asciiLower(authority[1] ?? "");
  let port = "";
  if (authority[3]) {
    const n = Number(authority[3]);
    if (n > 65535) return null;
    if (!((scheme === "http" && n === 80) || (scheme === "https" && n === 443))) {
      port = `:${String(n)}`;
    }
  }
  const path = encodeUrlPart(m[3] === "" ? "/" : (m[3] ?? ""), PATH_EXTRA);
  const query = encodeUrlPart(m[4] ?? "", QUERY_EXTRA);
  if (path === null || query === null) return null;
  return `${scheme}://${host}${port}${path}${query}`;
}

/** Canonical identity value, or null when `raw` is not a valid identifier of that scheme. */
export function normalizeIdentity(scheme: IdentityScheme, raw: string): string | null {
  if (raw.length > MAX_INPUT_CHARS && Array.from(raw).length > MAX_INPUT_CHARS) return null;
  switch (scheme) {
    case "doi":
      return normalizeDoi(raw);
    case "arxiv":
      return normalizeArxiv(raw);
    case "url":
      return normalizeUrl(raw);
  }
}

/** Where a candidate identity came from, for migration diagnostics. */
export type IdentityField =
  | "identifiers.doi"
  | "identifiers.arxiv"
  | "locator.value"
  | "locator.value#doi"
  | "locator.value#arxiv";

/**
 * Splits a locator URL into valid identities and invalid candidates. A doi.org or arxiv.org
 * link is a recognized identifier URL: its extracted identifier (query and fragment ignored)
 * must normalize, otherwise it is reported invalid. An ordinary URL yields only itself.
 */
export function analyzeLocatorUrl(url: string): {
  valid: { scheme: IdentityScheme; value: string; field: IdentityField }[];
  invalid: { scheme: IdentityScheme; field: IdentityField; raw: string }[];
} {
  const valid: { scheme: IdentityScheme; value: string; field: IdentityField }[] = [];
  const invalid: { scheme: IdentityScheme; field: IdentityField; raw: string }[] = [];
  const check = (scheme: IdentityScheme, field: IdentityField, input: string): void => {
    const value = normalizeIdentity(scheme, input);
    if (value === null) invalid.push({ scheme, field, raw: url });
    else valid.push({ scheme, value, field });
  };
  check("url", "locator.value", url);
  const base = trim(url).replace(/[?#][\s\S]*$/, "");
  if (/^https?:\/\/(?:dx\.)?doi\.org\//i.test(base)) check("doi", "locator.value#doi", base);
  if (/^https?:\/\/(?:www\.)?arxiv\.org\/(?:abs|pdf)\//i.test(base)) {
    check("arxiv", "locator.value#arxiv", base);
  }
  return { valid, invalid };
}

/** Valid identities a locator URL carries (see analyzeLocatorUrl). */
export function identitiesFromLocatorUrl(url: string): { scheme: IdentityScheme; value: string }[] {
  return analyzeLocatorUrl(url).valid.map(({ scheme, value }) => ({ scheme, value }));
}
