import type { PoolConfig } from "pg";
import {
  DEFAULT_RATE_LIMITS,
  type BucketRules,
  type RateLimitConfig,
  type TrustProxy,
} from "./limits.js";

/** Pure environment parsing for `main.ts`. Errors never include secret values or the database URL. */
export class ConfigError extends Error {
  override readonly name = "ConfigError";
}

export interface McpAccessConfig {
  /** Hostnames accepted in the Host header. Absent: loopback only. */
  allowedHosts?: string[];
  /** Hostnames accepted in the Origin header. Absent: loopback only. */
  allowedOriginHostnames?: string[];
}

export interface ServerConfig {
  hosted: boolean;
  connectionString: string;
  sessionSecret: string;
  host: string;
  port: number;
  allowedOrigins: string[];
  devMintToken?: string;
  snapshots: boolean;
  secureCookies: boolean;
  /** Directory of the built web app; served only when set (always set in hosted mode). */
  webDist?: string;
  mcp: McpAccessConfig;
  /** Hosted only: PEM of the CA that signs the database certificate (CBOARD_PG_CA_CERT). */
  caCert?: string;
  /** Hosted only: the sslmode of the database URL. */
  tlsMode?: "verify-full" | "verify-ca";
  /** Supabase Auth (#29). Required in hosted mode; optional locally. */
  supabase?: SupabaseConfig;
  /** MCP OAuth (#34, CBOARD_MCP_OAUTH=1); absent when off. */
  mcpOAuth?: McpOAuthConfig;
  /**
   * How the client address is found (CBOARD_TRUST_PROXY): `none` (socket only; local default),
   * `cloudflare` (CF-Connecting-IP; hosted default) or a number of X-Forwarded-For proxies.
   */
  trustProxy: TrustProxy;
  /** Hosted only: rate limits. Local mode has none, so tests and development are unaffected. */
  rateLimits?: RateLimitConfig;
}

export interface McpOAuthConfig {
  /** The MCP resource URL: `<public origin>/mcp`. Tokens must carry exactly this audience. */
  resource: string;
}

/**
 * CBOARD_MCP_OAUTH=1 turns on OAuth for /mcp through the Supabase OAuth server (#34). It needs the
 * Supabase settings (the issuer comes from CBOARD_SUPABASE_URL). CBOARD_MCP_RESOURCE defaults to
 * the public origin plus /mcp; an override must still be `/mcp` on one of the allowed origins.
 */
function parseMcpOAuth(
  env: Env,
  supabase: SupabaseConfig | undefined,
  allowedOrigins: readonly string[],
): McpOAuthConfig | undefined {
  const flag = env["CBOARD_MCP_OAUTH"];
  if (flag !== undefined && flag !== "0" && flag !== "1") {
    throw new ConfigError("CBOARD_MCP_OAUTH must be unset, 0 or 1");
  }
  if (flag !== "1") return undefined;
  if (!supabase) {
    throw new ConfigError("CBOARD_MCP_OAUTH=1 needs CBOARD_SUPABASE_URL and the publishable key");
  }
  const raw = env["CBOARD_MCP_RESOURCE"] || `${allowedOrigins[0] ?? ""}/mcp`;
  let url: URL;
  try {
    url = new URL(raw);
  } catch {
    throw new ConfigError(
      "CBOARD_MCP_RESOURCE must be a URL such as https://cboard.example.com/mcp",
    );
  }
  if (
    !allowedOrigins.includes(url.origin) ||
    raw !== `${url.origin}/mcp` ||
    url.username !== "" ||
    url.password !== ""
  ) {
    throw new ConfigError(
      "CBOARD_MCP_RESOURCE must be <an allowed web origin>/mcp, with no other path, query or fragment",
    );
  }
  return { resource: raw };
}

const LIMIT_BUCKETS = [
  "auth",
  "mcp",
  "mcp_public",
  "graph_public",
  "contributions",
  "upload",
] as const;

/** Digits only: "1e3", "-1", "0x10" and " 5 x" are refused. */
function strictInt(name: string, raw: string): number {
  const text = raw.trim();
  if (!/^\d+$/.test(text)) throw new ConfigError(`${name} must be a non-negative integer`);
  return Number(text);
}

/**
 * Hosted defaults, overridable per bucket and key with
 * CBOARD_RATE_LIMIT_<BUCKET>_<IP|PRINCIPAL|GLOBAL> (requests per minute; 0 removes that rule),
 * e.g. CBOARD_RATE_LIMIT_AUTH_IP=10. GLOBAL counts all clients together.
 */
function parseRateLimits(env: Env): RateLimitConfig {
  const result: Record<string, BucketRules> = {};
  for (const bucket of LIMIT_BUCKETS) {
    const rules: BucketRules = {};
    for (const key of ["ip", "principal", "global"] as const) {
      const name = `CBOARD_RATE_LIMIT_${bucket.toUpperCase()}_${key.toUpperCase()}`;
      const raw = env[name];
      let rule = DEFAULT_RATE_LIMITS[bucket]?.[key];
      if (raw !== undefined && raw.trim() !== "") {
        const perMinute = strictInt(name, raw);
        rule = perMinute === 0 ? undefined : { limit: perMinute, windowMs: 60_000 };
      }
      if (rule) rules[key] = rule;
    }
    result[bucket] = rules;
  }
  return result;
}

/** Unset: the default. `0`/`off`/`none`: socket only. `cloudflare`. A number: XFF hop count. */
function parseTrustProxy(raw: string | undefined, fallback: TrustProxy): TrustProxy {
  const text = raw?.trim().toLowerCase();
  if (text === undefined || text === "") return fallback;
  if (text === "off" || text === "none") return "none";
  if (text === "cloudflare") return "cloudflare";
  const hops = strictInt("CBOARD_TRUST_PROXY", text);
  if (hops > 10) throw new ConfigError("CBOARD_TRUST_PROXY hop count must be at most 10");
  return hops === 0 ? "none" : hops;
}

export interface SupabaseConfig {
  /** https://<ref>.supabase.co */
  url: string;
  /** Public key the browser uses to start a sign-in. */
  publishableKey: string;
  /** Server-only key for creating invitees' accounts (Admin API). Never sent to the browser. */
  secretKey?: string;
  /** Show email + password and emailed-link sign-in (needs SMTP; CBOARD_AUTH_EMAIL_SIGNIN=1). */
  emailSignIn: boolean;
}

/** CBOARD_SUPABASE_URL / _PUBLISHABLE_KEY / _SECRET_KEY. All or none of URL + publishable key. */
function parseSupabase(env: Env, hosted: boolean): SupabaseConfig | undefined {
  const url = env["CBOARD_SUPABASE_URL"];
  const publishableKey = env["CBOARD_SUPABASE_PUBLISHABLE_KEY"];
  const secretKey = env["CBOARD_SUPABASE_SECRET_KEY"];
  const emailFlag = env["CBOARD_AUTH_EMAIL_SIGNIN"];
  if (emailFlag !== undefined && emailFlag !== "0" && emailFlag !== "1") {
    throw new ConfigError("CBOARD_AUTH_EMAIL_SIGNIN must be unset, 0 or 1");
  }
  if (!url && !publishableKey && !secretKey) {
    if (hosted) {
      throw new ConfigError(
        "Hosted mode requires CBOARD_SUPABASE_URL, CBOARD_SUPABASE_PUBLISHABLE_KEY and CBOARD_SUPABASE_SECRET_KEY",
      );
    }
    return undefined;
  }
  if (!url || !publishableKey) {
    throw new ConfigError("CBOARD_SUPABASE_URL and CBOARD_SUPABASE_PUBLISHABLE_KEY go together");
  }
  let parsed: URL;
  try {
    parsed = new URL(url);
  } catch {
    throw new ConfigError("CBOARD_SUPABASE_URL must be a URL such as https://<ref>.supabase.co");
  }
  if (parsed.protocol !== "https:" || parsed.origin !== url.replace(/\/$/, "")) {
    throw new ConfigError("CBOARD_SUPABASE_URL must be a bare https origin");
  }
  if (hosted && !secretKey) {
    throw new ConfigError("Hosted mode requires CBOARD_SUPABASE_SECRET_KEY (invitee accounts)");
  }
  return {
    url: parsed.origin,
    publishableKey,
    emailSignIn: emailFlag === "1",
    ...(secretKey ? { secretKey } : {}),
  };
}

type Env = Readonly<Record<string, string | undefined>>;

const DEFAULT_WEB_DIST = "apps/web/dist/site";

function parsePort(raw: string): number {
  const port = Number(raw);
  if (!Number.isInteger(port) || port < 1 || port > 65535) {
    throw new ConfigError("Invalid API port");
  }
  return port;
}

function httpsOrigin(name: string, value: string): URL {
  let url: URL;
  try {
    url = new URL(value);
  } catch {
    throw new ConfigError(`${name} must be an origin such as https://cboard.example.com`);
  }
  if (url.protocol !== "https:") throw new ConfigError(`${name} must use https in hosted mode`);
  if (url.origin !== value.replace(/\/$/, "")) {
    throw new ConfigError(`${name} must be a bare origin (scheme and host only)`);
  }
  return url;
}

function requireVerifiedTls(connectionString: string, hasCaVar: boolean) {
  let params: URLSearchParams;
  try {
    params = new URL(connectionString).searchParams;
  } catch {
    throw new ConfigError("CBOARD_PG_RUNTIME_URL is not a valid connection URL");
  }
  const mode = params.get("sslmode");
  // `require` encrypts but does not verify the server certificate, so it is refused.
  if (mode !== "verify-full" && mode !== "verify-ca") {
    throw new ConfigError(
      "Hosted mode requires CBOARD_PG_RUNTIME_URL with sslmode=verify-full (or verify-ca)",
    );
  }
  if (!hasCaVar && !params.get("sslrootcert")) {
    throw new ConfigError(
      "Hosted mode requires the database CA: set CBOARD_PG_CA_CERT (PEM) or sslrootcert in CBOARD_PG_RUNTIME_URL",
    );
  }
  return mode;
}

/** Accepts PEM text, or PEM with literal backslash-n escapes (some env UIs flatten newlines). */
function parseCaCert(raw: string): string {
  const pem = raw.replaceAll("\\n", "\n").trim();
  if (!/^-----BEGIN CERTIFICATE-----[\s\S]+-----END CERTIFICATE-----$/.test(pem)) {
    throw new ConfigError("CBOARD_PG_CA_CERT must be PEM certificate text");
  }
  return pem;
}

const SSL_PARAMS = ["sslmode", "sslrootcert", "sslcert", "sslkey"];

/**
 * Pool options for the database. With a CA from CBOARD_PG_CA_CERT the ssl object is explicit and
 * the ssl* URL parameters are removed: pg merges the parsed URL over the config, so a leftover
 * sslmode would replace our ssl object.
 */
export function poolConfigFor(config: ServerConfig): PoolConfig {
  if (!config.caCert) return { connectionString: config.connectionString };
  const url = new URL(config.connectionString);
  for (const name of SSL_PARAMS) url.searchParams.delete(name);
  return {
    connectionString: url.toString(),
    ssl: {
      ca: config.caCert,
      rejectUnauthorized: true,
      // verify-ca checks the chain only, not the server name.
      ...(config.tlsMode === "verify-ca" ? { checkServerIdentity: () => undefined } : {}),
    },
  };
}

export function parseConfig(env: Env): ServerConfig {
  const hostedFlag = env["CBOARD_HOSTED"];
  if (hostedFlag !== undefined && hostedFlag !== "0" && hostedFlag !== "1") {
    throw new ConfigError("CBOARD_HOSTED must be unset, 0 or 1");
  }
  const hosted = hostedFlag === "1";
  const connectionString = env["CBOARD_PG_RUNTIME_URL"];
  const sessionSecret = env["CBOARD_API_SESSION_SECRET"];
  if (!connectionString || !sessionSecret || Buffer.byteLength(sessionSecret) < 32) {
    throw new ConfigError(
      "CBOARD_PG_RUNTIME_URL and a 32+ byte CBOARD_API_SESSION_SECRET are required",
    );
  }
  const extra = (env["CBOARD_WEB_EXTRA_ORIGINS"] ?? "")
    .split(",")
    .map((origin) => origin.trim())
    .filter(Boolean);
  const devMintToken = env["CBOARD_API_DEV_MINT_TOKEN"];
  const supabase = parseSupabase(env, hosted);

  if (!hosted) {
    const webDist = env["CBOARD_WEB_DIST"];
    // CBOARD_WEB_EXTRA_ORIGINS adds origins such as the HTTPS LAN address of `npm run dev:lan`.
    const allowedOrigins = [env["CBOARD_WEB_ORIGIN"] ?? "http://127.0.0.1:5393", ...extra];
    const mcpOAuth = parseMcpOAuth(env, supabase, allowedOrigins);
    return {
      hosted,
      connectionString,
      sessionSecret,
      host: "127.0.0.1",
      port: parsePort(env["CBOARD_API_PORT"] ?? "5394"),
      allowedOrigins,
      ...(devMintToken ? { devMintToken } : {}),
      snapshots: env["CBOARD_SNAPSHOTS"] !== "off",
      secureCookies: false,
      ...(webDist ? { webDist } : {}),
      mcp: {},
      trustProxy: parseTrustProxy(env["CBOARD_TRUST_PROXY"], "none"),
      ...(supabase ? { supabase } : {}),
      ...(mcpOAuth ? { mcpOAuth } : {}),
    };
  }

  if (devMintToken !== undefined) {
    throw new ConfigError("Hosted mode refuses CBOARD_API_DEV_MINT_TOKEN; unset it");
  }
  if (["0", "false", "off"].includes(env["CBOARD_SECURE_COOKIES"]?.toLowerCase() ?? "")) {
    throw new ConfigError("Hosted mode requires secure cookies; unset CBOARD_SECURE_COOKIES");
  }
  const rawCa = env["CBOARD_PG_CA_CERT"];
  const caCert = rawCa ? parseCaCert(rawCa) : undefined;
  const tlsMode = requireVerifiedTls(connectionString, caCert !== undefined);
  const webOrigin = env["CBOARD_WEB_ORIGIN"];
  if (!webOrigin) {
    throw new ConfigError("Hosted mode requires CBOARD_WEB_ORIGIN (the public https origin)");
  }
  const origins = [httpsOrigin("CBOARD_WEB_ORIGIN", webOrigin)];
  for (const value of extra) origins.push(httpsOrigin("CBOARD_WEB_EXTRA_ORIGINS", value));
  const allowedOrigins = origins.map((url) => url.origin);
  const mcpOAuth = parseMcpOAuth(env, supabase, allowedOrigins);
  return {
    hosted,
    connectionString,
    sessionSecret,
    host: "0.0.0.0",
    port: parsePort(env["PORT"] ?? env["CBOARD_API_PORT"] ?? "10000"),
    allowedOrigins,
    snapshots: env["CBOARD_SNAPSHOTS"] === "on",
    secureCookies: true,
    tlsMode,
    ...(caCert ? { caCert } : {}),
    webDist: env["CBOARD_WEB_DIST"] || DEFAULT_WEB_DIST,
    trustProxy: parseTrustProxy(env["CBOARD_TRUST_PROXY"], "cloudflare"),
    rateLimits: parseRateLimits(env),
    ...(supabase ? { supabase } : {}),
    ...(mcpOAuth ? { mcpOAuth } : {}),
    // Host: the public host only. Origin: every allowed origin's host.
    mcp: {
      allowedHosts: origins.slice(0, 1).map((url) => url.hostname),
      allowedOriginHostnames: origins.map((url) => url.hostname),
    },
  };
}
