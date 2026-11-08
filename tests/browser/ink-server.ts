import { randomBytes } from "node:crypto";
import type { Server } from "node:http";
import type { AddressInfo } from "node:net";
import {
  CSRF_HEADER,
  SESSION_COOKIE_NAME,
  createApiServer,
  csrfTokenFor,
  mintSession,
  sessionKeyFrom,
} from "@cboard/api";
import { CedarAuthorizationEvaluator } from "@cboard/authorization";
import { newId, type Uuid } from "@cboard/contracts";
import { OperationService } from "@cboard/operation-service";
import { Db, dropDatabaseAfterClose, migrate } from "@cboard/postgres";
import type { JournalDevConfig } from "@cboard/ink-core";
import pg from "pg";

/**
 * A real API server over a real, freshly migrated PostgreSQL database, for browser tests that
 * sync ink for real. It needs the same environment as the integration suite
 * (CBOARD_PG_ADMIN_URL, CBOARD_PG_OWNER_URL, CBOARD_PG_RUNTIME_URL, as `npm run test:isolated`
 * provides); without it `inkServerEnv()` is null and the dependent tests fail (they never skip).
 */
export interface InkServerEnv {
  admin: string;
  owner: string;
  runtime: string;
}

export function inkServerEnv(): InkServerEnv | null {
  const admin = process.env["CBOARD_PG_ADMIN_URL"];
  const owner = process.env["CBOARD_PG_OWNER_URL"];
  const runtime = process.env["CBOARD_PG_RUNTIME_URL"];
  return admin && owner && runtime ? { admin, owner, runtime } : null;
}

function withDatabase(url: string, database: string): string {
  const parsed = new URL(url);
  parsed.pathname = `/${database}`;
  return parsed.toString();
}

export interface ServerStroke {
  end_state: string;
  revision: number;
  points: unknown[][];
  chunk_ids: string[];
}

export interface InkServer {
  readonly workspaceId: Uuid;
  readonly boardId: Uuid;
  readonly principalId: Uuid;
  readonly origin: string;
  /** While true, the page's API requests fail as if the network were gone. */
  offline: boolean;
  /** While true, the first request carrying a re-derived key takes the network down. */
  cutOnReplacement: boolean;
  /** Journal identity for a page, as the cookie and CSRF token that belong to this session. */
  config(dbName: string, extra?: Partial<JournalDevConfig>): JournalDevConfig;
  /** Value for the `cookie` header of requests the test proxies to the API. */
  readonly cookie: string;
  boardRevision(): Promise<number>;
  /**
   * Another session's unrelated edit: a new Board revision (title change). No domain operation
   * revises a Board yet, so this is a trusted fixture write as the migration owner.
   */
  editBoard(): Promise<number>;
  stroke(strokeId: string): Promise<ServerStroke | null>;
  /** Receipt outcome recorded under an idempotency key, or null. */
  outcomeOf(idempotencyKey: string): Promise<string | null>;
  close(): Promise<void>;
}

export async function startInkServer(env: InkServerEnv): Promise<InkServer> {
  const database = `cboard_browser_${randomBytes(8).toString("hex")}`;
  const admin = new pg.Pool({ connectionString: env.admin, max: 1 });
  await admin.query(`CREATE DATABASE ${database} OWNER cboard_migrator`);
  await admin.query(`REVOKE ALL ON DATABASE ${database} FROM PUBLIC`);
  await admin.query(`GRANT CONNECT ON DATABASE ${database} TO cboard_runtime`);
  const owner = new pg.Pool({ connectionString: withDatabase(env.owner, database), max: 2 });
  await migrate(owner);
  const runtime = new pg.Pool({ connectionString: withDatabase(env.runtime, database), max: 6 });
  const db = new Db(runtime);
  const ownerDb = new Db(owner);

  const workspaceId = newId();
  const principalId = newId();
  await owner.query(
    `INSERT INTO workspace_members (workspace_id, principal_id, kind) VALUES ($1, $2, 'human')`,
    [workspaceId, principalId],
  );
  const service = new OperationService({ db, evaluator: new CedarAuthorizationEvaluator() });
  const boardId = newId();
  const created = await service.submit({
    operation_id: newId(),
    workspace_id: workspaceId,
    name: "CreateBoard",
    actor: { kind: "human", id: principalId, job_id: null },
    on_behalf_of: principalId,
    authz_context: { action: "apply", policy_ref: null, approval_id: null, grant_ref: null },
    targets: [{ kind: "Board", id: boardId, expected_revision: null }],
    causation: { job_id: null, operation_id: null },
    idempotency_key: `board-${boardId}`,
    lease: null,
    payload: { board_id: boardId, title: "browser board" },
  });
  if (created.outcome !== "ACCEPTED") throw new Error(`CreateBoard: ${JSON.stringify(created)}`);

  const secret = randomBytes(48);
  const key = sessionKeyFrom(secret);
  const server: Server = createApiServer({ db, sessionSecret: secret, service });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const origin = `http://127.0.0.1:${String((server.address() as AddressInfo).port)}`;
  const minted = mintSession(key, principalId);
  const csrf = csrfTokenFor(key, minted.claims.session_id);
  const cookie = `${SESSION_COOKIE_NAME}=${minted.cookieValue}`;

  const head = async (): Promise<{ revision: number; content: Record<string, unknown> }> => {
    const row = await ownerDb.tx("READ COMMITTED", (tx) =>
      tx.current(workspaceId, "Board", boardId),
    );
    if (!row) throw new Error("board missing");
    return row;
  };

  return {
    workspaceId,
    boardId,
    principalId,
    origin,
    offline: false,
    cutOnReplacement: false,
    cookie,
    config: (dbName, extra = {}) => ({
      dbName,
      baseUrl: "",
      workspaceId,
      boardId,
      principalId,
      csrf: { header: CSRF_HEADER, token: csrf },
      ...extra,
    }),
    boardRevision: async () => (await head()).revision,
    async editBoard() {
      const current = await head();
      const next = current.revision + 1;
      const operationId = newId();
      const commitId = newId();
      const principal = { kind: "human" as const, id: principalId };
      await ownerDb.tx("READ COMMITTED", async (tx) => {
        const sequence = await tx.allocateSequence(workspaceId);
        await tx.insertCommit(
          {
            id: commitId,
            workspace_id: workspaceId,
            operation_ids: [operationId],
            actor: principal,
            on_behalf_of: principalId,
            job_id: null,
            authority_ref: null,
            effect: "governance",
          },
          sequence,
        );
        await tx.insertOperation({
          operation_id: operationId,
          workspace_id: workspaceId,
          actor_id: principalId,
          idempotency_key: null,
          request_digest: null,
          name: "Fixture",
          outcome: "ACCEPTED",
          receipt: {},
          commit_id: commitId,
          parent_operation_id: null,
          envelope: {},
        });
        await tx.insertRevision({
          workspace_id: workspaceId,
          kind: "Board",
          id: boardId,
          revision: next,
          content: { ...current.content, title: `edited elsewhere r${String(next)}` },
          created_by: principal,
          created_operation_id: operationId,
        });
        if (!(await tx.advanceHead(workspaceId, "Board", boardId, current.revision))) {
          throw new Error("board head moved during the fixture edit");
        }
      });
      return next;
    },
    async stroke(strokeId) {
      const row = await ownerDb.tx("READ COMMITTED", (tx) =>
        tx.current(workspaceId, "Stroke", strokeId as Uuid),
      );
      if (!row) return null;
      const chunks = await owner.query<{ id: string; points: unknown[] }>(
        `SELECT id, points FROM stroke_chunks WHERE stroke_id = $1 ORDER BY idx`,
        [strokeId],
      );
      return {
        end_state: String(row.content["end_state"]),
        revision: row.revision,
        points: chunks.rows.map((r) => r.points),
        chunk_ids: chunks.rows.map((r) => r.id),
      };
    },
    async outcomeOf(idempotencyKey) {
      const result = await owner.query<{ outcome: string }>(
        `SELECT outcome FROM operations WHERE workspace_id = $1 AND idempotency_key = $2`,
        [workspaceId, idempotencyKey],
      );
      return result.rows[0]?.outcome ?? null;
    },
    async close() {
      await new Promise<void>((resolve, reject) => {
        server.closeAllConnections();
        server.close((error) => {
          if (error) reject(error);
          else resolve();
        });
      });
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
