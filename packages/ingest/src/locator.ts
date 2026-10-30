import { normalizeIdentity } from "@cboard/contracts";
import { domainToASCII } from "node:url";

/** Longest locator or identifier accepted (matches the identity normalizers' bound). */
export const MAX_VALUE_CHARS = 8192;

export class InvalidLocator extends Error {
  constructor(message: string) {
    super(message);
    this.name = "InvalidLocator";
  }
}

export interface SafeUrl {
  /** Credential-free, fragment-free, ASCII-host URL: the only form that is stored or logged. */
  href: string;
  hostname: string;
  hadCredentials: boolean;
}

/**
 * Parses an http(s) URL for fetching and storage. Userinfo and the fragment are dropped
 * (credentials are never sent, stored, or used for identity); a Unicode host is converted
 * with domainToASCII before identity normalization, and anything that does not convert is
 * unsupported. Error messages never echo the input.
 */
export function parseHttpUrl(raw: string, base?: string): SafeUrl {
  if (raw.length > MAX_VALUE_CHARS) throw new InvalidLocator("URL is longer than 8192 characters");
  let url: URL;
  try {
    url = new URL(raw.trim(), base);
  } catch {
    throw new InvalidLocator("not a valid URL");
  }
  if (url.protocol !== "http:" && url.protocol !== "https:") {
    throw new InvalidLocator("only http and https URLs are supported");
  }
  const ascii = domainToASCII(url.hostname.replace(/^\[|\]$/g, ""));
  if (url.hostname === "" || (ascii === "" && !url.hostname.startsWith("["))) {
    throw new InvalidLocator("the host name is not supported");
  }
  const hadCredentials = url.username !== "" || url.password !== "";
  url.username = "";
  url.password = "";
  url.hash = "";
  if (url.href.length > MAX_VALUE_CHARS) throw new InvalidLocator("URL is too long");
  return { href: url.href, hostname: url.hostname.replace(/^\[|\]$/g, ""), hadCredentials };
}

/** A URL ready to be a source locator: parseHttpUrl plus a check that it has an identity. */
export function locatorUrl(raw: string): SafeUrl {
  const safe = parseHttpUrl(raw);
  if (normalizeIdentity("url", safe.href) === null) {
    throw new InvalidLocator("the URL is not a supported identifier");
  }
  return safe;
}

/** DOI text accepted by identity normalization, or an InvalidLocator. */
export function checkedDoi(raw: string): { doi: string; url: string } {
  if (raw.length > MAX_VALUE_CHARS) throw new InvalidLocator("DOI is longer than 8192 characters");
  const normalized = normalizeIdentity("doi", raw);
  if (normalized === null) throw new InvalidLocator("not a supported DOI");
  const decoded = decodeURIComponent(normalized);
  const path = decoded.split("/").map(encodeURIComponent).join("/");
  return { doi: decoded, url: `https://doi.org/${path}` };
}
