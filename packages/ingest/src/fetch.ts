import { RAW_CONTENT_MAX_BYTES, type IngestFailureCode } from "@cboard/contracts";
import { lookup as dnsLookup } from "node:dns/promises";
import http from "node:http";
import https from "node:https";
import { isIP } from "node:net";
import { InvalidLocator, parseHttpUrl } from "./locator.js";
import { isBlockedAddress, isBlockedHostname } from "./netguard.js";

export interface ResolvedAddress {
  address: string;
  family: number;
}

export interface FetchPolicy {
  maxBytes: number;
  /**
   * One wall-clock budget for the whole fetch: DNS, every redirect hop and every connection
   * attempt share it, and nothing started inside it can outlive it.
   */
  timeoutMs: number;
  maxRedirects: number;
  /**
   * Resolves a host name to every address it maps to; injectable for tests. The signal aborts
   * when the overall fetch deadline passes; a resolver that cannot be cancelled (getaddrinfo)
   * is abandoned and its late answer is ignored.
   */
  lookup(hostname: string, signal: AbortSignal): Promise<ResolvedAddress[]>;
  /**
   * Decides whether a resolved address may be connected to. The default refuses everything
   * but globally routable unicast addresses; overriding it is for tests only.
   */
  isAddressAllowed(address: string): boolean;
}

export const DEFAULT_FETCH_POLICY: FetchPolicy = {
  maxBytes: RAW_CONTENT_MAX_BYTES,
  timeoutMs: 15_000,
  maxRedirects: 5,
  lookup: (hostname) => dnsLookup(hostname, { all: true, order: "verbatim" }),
  isAddressAllowed: (address) => !isBlockedAddress(address),
};

/** A fetch failure that maps to a stored ingestion failure. Messages never contain URLs. */
export class FetchFailure extends Error {
  constructor(
    readonly code: IngestFailureCode,
    message: string,
    readonly status: number | null = null,
  ) {
    super(message);
    this.name = "FetchFailure";
  }
}

export interface Fetched {
  body: Buffer;
  /** Credential-free URL of the last hop. */
  finalUrl: string;
  status: number;
  contentType: string;
}

const MEDIA_TYPES = new Set(["text/html", "application/xhtml+xml", "text/plain"]);

const timedOut = (): FetchFailure => new FetchFailure("FETCH_TIMEOUT", "the fetch timed out");

/** Rejects with FETCH_TIMEOUT as soon as the shared budget is spent, whatever `work` is doing. */
function withinBudget<T>(work: Promise<T>, signal: AbortSignal): Promise<T> {
  if (signal.aborted) return Promise.reject(timedOut());
  return new Promise<T>((resolve, reject) => {
    const onAbort = (): void => {
      reject(timedOut());
    };
    signal.addEventListener("abort", onAbort, { once: true });
    work.then(
      (value) => {
        signal.removeEventListener("abort", onAbort);
        resolve(value);
      },
      (error: unknown) => {
        signal.removeEventListener("abort", onAbort);
        reject(error instanceof Error ? error : new Error("lookup failed"));
      },
    );
  });
}

/** Every validated address for the host, resolved within the shared budget. */
async function validatedAddresses(
  hostname: string,
  policy: FetchPolicy,
  signal: AbortSignal,
): Promise<ResolvedAddress[]> {
  const literal = isIP(hostname);
  if (literal === 0 && isBlockedHostname(hostname)) {
    throw new FetchFailure("FETCH_BLOCKED", `host ${hostname} is not allowed`);
  }
  let addresses: ResolvedAddress[];
  if (literal !== 0) {
    addresses = [{ address: hostname, family: literal }];
  } else {
    try {
      addresses = await withinBudget(policy.lookup(hostname, signal), signal);
    } catch (error) {
      if (error instanceof FetchFailure) throw error;
      throw new FetchFailure("FETCH_STATUS", `host ${hostname} could not be resolved`);
    }
  }
  if (addresses.length === 0) {
    throw new FetchFailure("FETCH_STATUS", `host ${hostname} could not be resolved`);
  }
  // Every address must pass: a name that maps to any private address is refused outright.
  if (addresses.some((a) => isIP(a.address) === 0 || !policy.isAddressAllowed(a.address))) {
    throw new FetchFailure("FETCH_BLOCKED", `host ${hostname} resolves to a disallowed address`);
  }
  return addresses.map((a) => ({ address: a.address, family: isIP(a.address) }));
}

/** A connection that failed before any response; the next validated address may be tried. */
class ConnectFailure extends FetchFailure {}

interface Hop {
  status: number;
  location: string | null;
  contentType: string;
  body: Buffer | null;
}

function requestHop(
  href: string,
  target: ResolvedAddress,
  policy: FetchPolicy,
  signal: AbortSignal,
): Promise<Hop> {
  const url = new URL(href);
  const secure = url.protocol === "https:";
  const hostname = url.hostname.replace(/^\[|\]$/g, "");
  return new Promise<Hop>((resolve, reject) => {
    if (signal.aborted) {
      reject(timedOut());
      return;
    }
    let settled = false;
    let responded = false;
    const onAbort = (): void => {
      fail(timedOut());
    };
    const finish = (): void => {
      settled = true;
      signal.removeEventListener("abort", onAbort);
    };
    const fail = (error: Error): void => {
      if (settled) return;
      finish();
      request.destroy();
      reject(error);
    };
    const request = (secure ? https : http).request(
      {
        host: hostname,
        port: url.port === "" ? (secure ? 443 : 80) : Number(url.port),
        path: `${url.pathname}${url.search}`,
        method: "GET",
        agent: false,
        // The connection goes to the address that was validated, never to a second lookup.
        lookup: (_name, options, callback) => {
          if (options.all) callback(null, [{ address: target.address, family: target.family }]);
          else callback(null, target.address, target.family);
        },
        ...(secure && isIP(hostname) === 0 ? { servername: hostname } : {}),
        headers: {
          "user-agent": "cboard-ingest/1",
          accept: "text/html,application/xhtml+xml,text/plain;q=0.9",
          "accept-encoding": "identity",
        },
      },
      (response) => {
        responded = true;
        const status = response.statusCode ?? 0;
        const location = response.headers.location ?? null;
        if (status >= 300 && status < 400) {
          response.resume();
          finish();
          resolve({ status, location, contentType: "", body: null });
          return;
        }
        const contentType = (response.headers["content-type"] ?? "")
          .split(";")[0]
          ?.trim()
          .toLowerCase();
        const encoding = (response.headers["content-encoding"] ?? "identity").toLowerCase();
        const length = Number(response.headers["content-length"] ?? "0");
        if (status < 200 || status >= 300) {
          fail(new FetchFailure("FETCH_STATUS", `the server answered ${String(status)}`, status));
        } else if (!MEDIA_TYPES.has(contentType ?? "") || encoding !== "identity") {
          fail(new FetchFailure("UNSUPPORTED_MEDIA", "the response is not HTML or plain text"));
        } else if (length > policy.maxBytes) {
          fail(new FetchFailure("FETCH_TOO_LARGE", "the response is larger than the limit"));
        } else {
          const chunks: Buffer[] = [];
          let size = 0;
          response.on("data", (chunk: Buffer) => {
            size += chunk.length;
            if (size > policy.maxBytes) {
              fail(new FetchFailure("FETCH_TOO_LARGE", "the response is larger than the limit"));
              return;
            }
            chunks.push(chunk);
          });
          response.on("end", () => {
            if (settled) return;
            finish();
            resolve({
              status,
              location: null,
              contentType: contentType ?? "",
              body: Buffer.concat(chunks),
            });
          });
          response.on("error", () => {
            fail(new FetchFailure("FETCH_STATUS", "the connection failed while reading"));
          });
        }
      },
    );
    signal.addEventListener("abort", onAbort, { once: true });
    request.on("error", (error: NodeJS.ErrnoException) => {
      const message = `the connection failed (${error.code ?? "error"})`;
      fail(
        responded
          ? new FetchFailure("FETCH_STATUS", message)
          : new ConnectFailure("FETCH_STATUS", message),
      );
    });
    request.end();
  });
}

/**
 * Fetches an http(s) URL with node built-ins only. Every hop (the first request and each
 * redirect) is parsed, scheme-checked, resolved and address-validated, then connected to by
 * the validated address, so a name that re-resolves to a private address after validation
 * cannot be reached. No credentials are ever sent: userinfo is dropped before the request,
 * and a redirect that carries userinfo is refused.
 */
export async function safeFetch(
  rawUrl: string,
  overrides: Partial<FetchPolicy> = {},
): Promise<Fetched> {
  const policy: FetchPolicy = { ...DEFAULT_FETCH_POLICY, ...overrides };
  const budget = new AbortController();
  const timer = setTimeout(() => {
    budget.abort();
  }, policy.timeoutMs);
  try {
    return await followRedirects(rawUrl, policy, budget.signal);
  } finally {
    clearTimeout(timer);
    // Anything still pending (an abandoned lookup, a late socket) is told to stop.
    budget.abort();
  }
}

async function followRedirects(
  rawUrl: string,
  policy: FetchPolicy,
  signal: AbortSignal,
): Promise<Fetched> {
  let current: string;
  try {
    current = parseHttpUrl(rawUrl).href;
  } catch (error) {
    if (error instanceof InvalidLocator) throw new FetchFailure("FETCH_BLOCKED", error.message);
    throw error;
  }
  for (let hop = 0; ; hop++) {
    const targets = await validatedAddresses(parseHttpUrl(current).hostname, policy, signal);
    let answer: Hop | null = null;
    for (const [i, target] of targets.entries()) {
      try {
        answer = await requestHop(current, target, policy, signal);
        break;
      } catch (error) {
        if (!(error instanceof ConnectFailure) || i === targets.length - 1) throw error;
      }
    }
    if (answer === null) throw new FetchFailure("FETCH_STATUS", "no address could be reached");
    if (answer.body !== null) {
      return {
        body: answer.body,
        finalUrl: current,
        status: answer.status,
        contentType: answer.contentType,
      };
    }
    if (answer.location === null) {
      throw new FetchFailure("FETCH_STATUS", "a redirect carried no location", answer.status);
    }
    if (hop >= policy.maxRedirects) {
      throw new FetchFailure("FETCH_BLOCKED", "too many redirects");
    }
    let next;
    try {
      next = parseHttpUrl(answer.location, current);
    } catch {
      throw new FetchFailure("FETCH_BLOCKED", "a redirect pointed to an unsupported URL");
    }
    if (next.hadCredentials) {
      throw new FetchFailure("FETCH_BLOCKED", "a redirect carried URL credentials");
    }
    current = next.href;
  }
}
