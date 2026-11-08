import { randomBytes } from "node:crypto";
import http, { type Server } from "node:http";
import type { AddressInfo } from "node:net";
import { fileURLToPath } from "node:url";
import { createIngestHandlers, createApiServer } from "@cboard/api";
import { CedarAuthorizationEvaluator } from "@cboard/authorization";
import { newId, type Uuid } from "@cboard/contracts";
import { IngestionService } from "@cboard/ingest";
import { OperationService } from "@cboard/operation-service";
import { Db, dropDatabaseAfterClose, migrate } from "@cboard/postgres";
import pg from "pg";
import { createServer as createVite, type ViteDevServer } from "vite";

/**
 * The real stack for the web evidence spec: a freshly migrated disposable database, the real API
 * (sessions, CSRF, ingestion, operations) and the real apps/web served by Vite with `/v1`
 * proxied to the API, so the browser sees one origin. The three CBOARD_PG_*_URL variables are
 * REQUIRED (as `npm run test:browser:isolated` provides): `webServerEnv()` throws instead of
 * returning null so a missing database fails the run rather than skipping it.
 *
 * Synthetic parts, by design: two principals and their workspaces are inserted as the migration
 * owner (there is no workspace-creation operation or production login yet); sessions are dev
 * sessions minted with a per-run token; the ingest fetch policy allows loopback so the spec can
 * ingest a local HTML fixture; sources are otherwise real ingestion.
 */
export interface WebServerEnv {
  admin: string;
  owner: string;
  runtime: string;
}

export function webServerEnv(): WebServerEnv {
  const admin = process.env["CBOARD_PG_ADMIN_URL"];
  const owner = process.env["CBOARD_PG_OWNER_URL"];
  const runtime = process.env["CBOARD_PG_RUNTIME_URL"];
  if (!admin || !owner || !runtime) {
    throw new Error(
      "CBOARD_PG_ADMIN_URL, CBOARD_PG_OWNER_URL and CBOARD_PG_RUNTIME_URL are required for the web " +
        "evidence spec. Run it with `npm run test:browser:isolated -- --project=web` (or provide a " +
        "disposable database yourself). It never skips.",
    );
  }
  return { admin, owner, runtime };
}

function port(name: string, fallback: number): number {
  const raw = process.env[name];
  if (raw === undefined || raw === "") return fallback;
  const value = Number(raw);
  if (!Number.isInteger(value) || value < 1 || value > 65535) {
    throw new Error(`${name} must be a TCP port, got "${raw}"`);
  }
  return value;
}

export const WEB_PORT = port("CBOARD_WEB_PORT", 5393);
export const API_PORT = port("CBOARD_WEB_API_PORT", 5394);

function withDatabase(url: string, database: string): string {
  const parsed = new URL(url);
  parsed.pathname = `/${database}`;
  return parsed.toString();
}

export interface Member {
  principalId: Uuid;
  workspaceId: Uuid;
}

export interface WebStack {
  readonly webOrigin: string;
  readonly apiOrigin: string;
  readonly mintToken: string;
  /** Two unrelated users, each the only member of their own workspace. */
  readonly a: Member;
  readonly b: Member;
  /** A local HTML page the ingest adapter may fetch (loopback allowed in this stack only). */
  readonly fixtureUrl: string;
  /** Current head content of one record, read as the migration owner (trusted fixture read). */
  head(workspace: Uuid, table: string, id: string): Promise<Record<string, unknown> | null>;
  count(workspace: Uuid, table: string): Promise<number>;
  /** One row of an immutable table (no revision column), read as the migration owner. */
  immutableRow(workspace: Uuid, table: string, id: string): Promise<Record<string, unknown> | null>;
  /** Stored raw stroke chunks of a workspace, in stroke and index order. */
  strokeChunks(workspace: Uuid): Promise<{ stroke_id: string; idx: number; points: unknown[] }[]>;
  completedStrokes(workspace: Uuid): Promise<number>;
  close(): Promise<void>;
}

const FIXTURE_HTML = `<!doctype html><html><head><title>Fixture</title></head><body>
<h1>Fever study</h1><p>Aspirin reduced fever in 62% of patients.</p><p>Pain scores fell by 3 points.</p>
</body></html>`;

const listen = (server: Server, listenPort: number): Promise<number> =>
  new Promise((resolve, reject) => {
    server.once("error", reject);
    server.listen(listenPort, "127.0.0.1", () => {
      resolve((server.address() as AddressInfo).port);
    });
  });

const closeServer = (server: Server): Promise<void> =>
  new Promise((resolve, reject) => {
    server.closeAllConnections();
    server.close((error) => {
      if (error) reject(error);
      else resolve();
    });
  });

export async function startWebStack(env: WebServerEnv): Promise<WebStack> {
  const database = `cboard_web_${randomBytes(8).toString("hex")}`;
  const admin = new pg.Pool({ connectionString: env.admin, max: 1 });
  await admin.query(`CREATE DATABASE ${database} OWNER cboard_migrator`);
  await admin.query(`REVOKE ALL ON DATABASE ${database} FROM PUBLIC`);
  await admin.query(`GRANT CONNECT ON DATABASE ${database} TO cboard_runtime`);
  const owner = new pg.Pool({ connectionString: withDatabase(env.owner, database), max: 2 });
  await migrate(owner);
  const runtime = new pg.Pool({ connectionString: withDatabase(env.runtime, database), max: 8 });
  const db = new Db(runtime);

  const a: Member = { principalId: newId(), workspaceId: newId() };
  const b: Member = { principalId: newId(), workspaceId: newId() };
  for (const m of [a, b]) {
    await owner.query(
      `INSERT INTO workspace_members (workspace_id, principal_id, kind) VALUES ($1, $2, 'human')`,
      [m.workspaceId, m.principalId],
    );
  }

  const fixture = http.createServer((_req, res) => {
    res.writeHead(200, { "content-type": "text/html; charset=utf-8" });
    res.end(FIXTURE_HTML);
  });
  const fixturePort = await listen(fixture, 0);

  const service = new OperationService({ db, evaluator: new CedarAuthorizationEvaluator() });
  const ingestion = new IngestionService({
    db,
    submitter: service,
    fetchPolicy: { isAddressAllowed: (address: string) => address === "127.0.0.1" },
  });
  const mintToken = randomBytes(24).toString("hex");
  const api = createApiServer({
    db,
    service,
    sessionSecret: randomBytes(48),
    devMintToken: mintToken,
    // The browser's origin is the Vite server's; the proxy does not preserve the Host header.
    allowedOrigins: [`http://127.0.0.1:${String(WEB_PORT)}`],
    ingest: createIngestHandlers(ingestion),
  });
  const apiPort = await listen(api, API_PORT);
  const apiOrigin = `http://127.0.0.1:${String(apiPort)}`;

  // Watcher and HMR are off so a file save cannot reload the page in the middle of a test.
  const vite: ViteDevServer = await createVite({
    root: fileURLToPath(new URL("../../apps/web", import.meta.url)),
    configFile: false,
    logLevel: "warn",
    server: {
      host: "127.0.0.1",
      port: WEB_PORT,
      strictPort: true,
      watch: null,
      hmr: false,
      proxy: { "/v1": apiOrigin },
    },
  });
  await vite.listen();
  const webOrigin = `http://127.0.0.1:${String(WEB_PORT)}`;

  const safe = /^[a-z_]+$/;
  return {
    webOrigin,
    apiOrigin,
    mintToken,
    a,
    b,
    fixtureUrl: `http://127.0.0.1:${String(fixturePort)}/fever.html`,
    async head(workspace, table, id) {
      if (!safe.test(table)) throw new Error("bad table");
      const heads = await owner.query(
        `SELECT r.* FROM ${table} r WHERE r.workspace_id = $1 AND r.id = $2
         ORDER BY r.revision DESC LIMIT 1`,
        [workspace, id],
      );
      return (heads.rows[0] as Record<string, unknown> | undefined) ?? null;
    },
    async immutableRow(workspace, table, id) {
      if (!safe.test(table)) throw new Error("bad table");
      const result = await owner.query(
        `SELECT r.* FROM ${table} r WHERE r.workspace_id = $1 AND r.id = $2`,
        [workspace, id],
      );
      return (result.rows[0] as Record<string, unknown> | undefined) ?? null;
    },
    async count(workspace, table) {
      if (!safe.test(table)) throw new Error("bad table");
      const result = await owner.query<{ n: string }>(
        `SELECT count(*) AS n FROM ${table} WHERE workspace_id = $1`,
        [workspace],
      );
      return Number(result.rows[0]?.n ?? 0);
    },
    async strokeChunks(workspace) {
      const result = await owner.query<{ stroke_id: string; idx: number; points: unknown[] }>(
        `SELECT stroke_id, idx, points FROM stroke_chunks WHERE workspace_id = $1
         ORDER BY stroke_id, idx`,
        [workspace],
      );
      return result.rows;
    },
    async completedStrokes(workspace) {
      const result = await owner.query<{ n: string }>(
        `SELECT count(*) AS n FROM stroke_heads h JOIN strokes r
           ON r.workspace_id = h.workspace_id AND r.id = h.id AND r.revision = h.revision
         WHERE h.workspace_id = $1 AND r.end_state = 'completed'`,
        [workspace],
      );
      return Number(result.rows[0]?.n ?? 0);
    },
    async close() {
      await vite.close();
      await closeServer(api);
      await closeServer(fixture);
      await db.close();
      await owner.end();
      try {
        await dropDatabaseAfterClose(admin, database);
      } finally {
        await admin.end();
      }
    },
  };
}
