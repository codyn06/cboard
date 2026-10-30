import type { IncomingMessage } from "node:http";

export function isEncrypted(req: IncomingMessage): boolean {
  return (req.socket as { encrypted?: boolean }).encrypted === true;
}

function header(req: IncomingMessage, name: string): string | undefined {
  const value = req.headers[name];
  return Array.isArray(value) ? value.join(",") : value;
}

export type CrossSiteVerdict = "ok" | "cross_site";

/**
 * Cross-site protection for browser requests. State-changing requests need a
 * same-origin proof: an Origin in the allow-list, or (when Origin is absent) a
 * Sec-Fetch-Site of same-origin. Sec-Fetch-Site: cross-site is refused for every method.
 * A separate CSRF header token is checked by the caller.
 */
export function checkCrossSite(
  req: IncomingMessage,
  mutating: boolean,
  allowedOrigins: readonly string[],
): CrossSiteVerdict {
  const fetchSite = header(req, "sec-fetch-site");
  if (fetchSite === "cross-site") return "cross_site";
  if (!mutating) return "ok";
  const origin = header(req, "origin");
  if (origin !== undefined) {
    const allowed =
      allowedOrigins.length > 0
        ? allowedOrigins
        : [`${isEncrypted(req) ? "https" : "http"}://${header(req, "host") ?? ""}`];
    return allowed.includes(origin) ? "ok" : "cross_site";
  }
  return fetchSite === "same-origin" ? "ok" : "cross_site";
}
