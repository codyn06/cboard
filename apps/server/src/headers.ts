/**
 * Hosted-mode security headers. Applied to every response (API, MCP, static); HTML documents
 * additionally get a full Content-Security-Policy.
 */
export const HOSTED_HEADERS: Readonly<Record<string, string>> = {
  "strict-transport-security": "max-age=31536000; includeSubDomains",
  "x-content-type-options": "nosniff",
  "referrer-policy": "no-referrer",
  "x-frame-options": "DENY",
  "content-security-policy": "frame-ancestors 'none'",
};

/**
 * CSP for HTML documents. `connectSources` are extra origins for fetch/XHR (the Supabase project
 * for sign-in). No 'unsafe-eval' unless the CSP browser spec proves the app needs it.
 */
export function htmlCsp(connectSources: readonly string[] = []): string {
  return [
    "default-src 'self'",
    "script-src 'self' 'wasm-unsafe-eval'",
    "style-src 'self' 'unsafe-inline'",
    "img-src 'self' data: blob:",
    "font-src 'self'",
    "worker-src 'self' blob:",
    ["connect-src 'self' wss:", ...connectSources].join(" "),
    "frame-ancestors 'none'",
    "base-uri 'self'",
    "form-action 'self'",
  ].join("; ");
}
