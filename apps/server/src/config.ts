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

function requireVerifiedTls(connectionString: string): void {
  let mode: string | null;
  try {
    mode = new URL(connectionString).searchParams.get("sslmode");
  } catch {
    throw new ConfigError("CBOARD_PG_RUNTIME_URL is not a valid connection URL");
  }
  // `require` encrypts but does not verify the server certificate, so it is refused.
  if (mode !== "verify-full" && mode !== "verify-ca") {
    throw new ConfigError(
      "Hosted mode requires CBOARD_PG_RUNTIME_URL with sslmode=verify-full (or verify-ca); add sslrootcert for a private CA",
    );
  }
}

export function parseConfig(env: Env): ServerConfig {
  const hosted = env["CBOARD_HOSTED"] === "1";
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

  if (!hosted) {
    const webDist = env["CBOARD_WEB_DIST"];
    return {
      hosted,
      connectionString,
      sessionSecret,
      host: "127.0.0.1",
      port: parsePort(env["CBOARD_API_PORT"] ?? "5394"),
      // CBOARD_WEB_EXTRA_ORIGINS adds origins such as the HTTPS LAN address of `npm run dev:lan`.
      allowedOrigins: [env["CBOARD_WEB_ORIGIN"] ?? "http://127.0.0.1:5393", ...extra],
      ...(devMintToken ? { devMintToken } : {}),
      snapshots: env["CBOARD_SNAPSHOTS"] !== "off",
      secureCookies: false,
      ...(webDist ? { webDist } : {}),
      mcp: {},
    };
  }

  if (devMintToken !== undefined) {
    throw new ConfigError("Hosted mode refuses CBOARD_API_DEV_MINT_TOKEN; unset it");
  }
  if (["0", "false", "off"].includes(env["CBOARD_SECURE_COOKIES"]?.toLowerCase() ?? "")) {
    throw new ConfigError("Hosted mode requires secure cookies; unset CBOARD_SECURE_COOKIES");
  }
  requireVerifiedTls(connectionString);
  const webOrigin = env["CBOARD_WEB_ORIGIN"];
  if (!webOrigin) {
    throw new ConfigError("Hosted mode requires CBOARD_WEB_ORIGIN (the public https origin)");
  }
  const origins = [httpsOrigin("CBOARD_WEB_ORIGIN", webOrigin)];
  for (const value of extra) origins.push(httpsOrigin("CBOARD_WEB_EXTRA_ORIGINS", value));
  return {
    hosted,
    connectionString,
    sessionSecret,
    host: "0.0.0.0",
    port: parsePort(env["PORT"] ?? env["CBOARD_API_PORT"] ?? "10000"),
    allowedOrigins: origins.map((url) => url.origin),
    snapshots: env["CBOARD_SNAPSHOTS"] === "on",
    secureCookies: true,
    webDist: env["CBOARD_WEB_DIST"] || DEFAULT_WEB_DIST,
    // Host: the public host only. Origin: every allowed origin's host.
    mcp: {
      allowedHosts: [origins[0]?.hostname ?? ""],
      allowedOriginHostnames: origins.map((url) => url.hostname),
    },
  };
}
