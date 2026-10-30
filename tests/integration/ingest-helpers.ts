import { CedarAuthorizationEvaluator } from "@cboard/authorization";
import { newId, type HumanSession, type Receipt, type Uuid } from "@cboard/contracts";
import {
  IngestionService,
  type HumanSubmitter,
  type IngestHooks,
  type IngestRequest,
  type IngestResult,
} from "@cboard/ingest";
import { OperationService } from "@cboard/operation-service";
import { once } from "node:events";
import http from "node:http";
import type { AddressInfo } from "node:net";
import { World } from "./harness.js";

/** A local origin whose responses and request log tests control. */
export class FakeOrigin {
  readonly hits: { url: string; headers: http.IncomingHttpHeaders }[] = [];
  readonly routes = new Map<string, (res: http.ServerResponse) => void>();
  private server: http.Server;
  port = 0;

  constructor() {
    this.server = http.createServer((req, res) => {
      this.hits.push({ url: req.url ?? "", headers: req.headers });
      const route = this.routes.get(req.url ?? "");
      if (route) route(res);
      else {
        res.writeHead(404, { "content-type": "text/plain" });
        res.end("missing");
      }
    });
  }

  async start(): Promise<void> {
    this.server.listen(0, "127.0.0.1");
    await once(this.server, "listening");
    this.port = (this.server.address() as AddressInfo).port;
  }

  async stop(): Promise<void> {
    this.server.closeAllConnections();
    this.server.close();
    await once(this.server, "close");
  }

  url(path: string): string {
    return `http://127.0.0.1:${String(this.port)}${path}`;
  }

  page(path: string, body: string, type = "text/html; charset=utf-8", delayMs = 0): void {
    this.routes.set(path, (res) => {
      const send = () => {
        res.writeHead(200, { "content-type": type });
        res.end(body);
      };
      if (delayMs > 0) setTimeout(send, delayMs);
      else send();
    });
  }

  count(path: string): number {
    return this.hits.filter((h) => h.url === path).length;
  }
}

export interface Rig {
  w: World;
  ops: OperationService;
  origin: FakeOrigin;
  session(id?: Uuid): HumanSession;
  service(overrides?: {
    submitter?: HumanSubmitter;
    hooks?: IngestHooks;
    leaseMs?: number;
    allowAll?: boolean;
  }): IngestionService;
  request(over?: Partial<IngestRequest>): IngestRequest;
}

export async function makeRig(): Promise<Rig> {
  const w = await World.create();
  const ops = new OperationService({ db: w.db, evaluator: new CedarAuthorizationEvaluator() });
  const origin = new FakeOrigin();
  await origin.start();
  return {
    w,
    ops,
    origin,
    session: (id = w.human.id) => ({ kind: "human_session", principal_id: id, session_id: "s" }),
    service: (overrides = {}) =>
      new IngestionService({
        db: w.db,
        submitter: overrides.submitter ?? ops,
        doiBase: origin.url("/doi/"),
        ...(overrides.leaseMs === undefined ? {} : { leaseMs: overrides.leaseMs }),
        ...(overrides.hooks === undefined ? {} : { hooks: overrides.hooks }),
        // Only the local fake origin is reachable; every other address stays blocked.
        fetchPolicy: overrides.allowAll
          ? {}
          : { isAddressAllowed: (address: string) => address === "127.0.0.1" },
      }),
    request: (over = {}) => ({
      workspace_id: w.workspace,
      idempotency_key: `ingest-${newId()}`,
      operation_id: newId(),
      source_id: newId(),
      snapshot_id: newId(),
      mode: "text",
      body: Buffer.from("Default pasted text."),
      ...over,
    }),
  };
}

export async function closeRig(rig: Rig): Promise<void> {
  await rig.origin.stop();
  await rig.w.close();
}

export function expectStatus<S extends IngestResult["status"]>(
  result: IngestResult,
  status: S,
): Extract<IngestResult, { status: S }> {
  if (result.status !== status) {
    throw new Error(`expected ${status}, got ${JSON.stringify(result)}`);
  }
  return result as Extract<IngestResult, { status: S }>;
}

/** Wraps a submitter to count calls and optionally script outcomes. */
export class ScriptedSubmitter implements HumanSubmitter {
  calls = 0;
  constructor(
    private readonly inner: HumanSubmitter,
    private readonly script: (call: number) => "real" | "throw" | Receipt = () => "real",
  ) {}

  async submitIngestedAsHuman(raw: unknown, session: HumanSession): Promise<Receipt> {
    this.calls++;
    const step = this.script(this.calls);
    if (step === "throw") throw new Error("connection reset");
    if (step === "real") return this.inner.submitIngestedAsHuman(raw, session);
    return step;
  }
}

export async function ledger(w: World, key: string) {
  const result = await w.owner.query(
    `SELECT state, failure, frozen_envelope, lease_token, lease_expires_at,
            encode(frozen_raw_content, 'hex') AS raw_hex
     FROM ingestion_requests WHERE workspace_id = $1 AND idempotency_key = $2`,
    [w.workspace, key],
  );
  return result.rows[0] as
    | {
        state: string;
        failure: { code: string; message: string; status: number | null } | null;
        frozen_envelope: Record<string, unknown> | null;
        lease_token: string | null;
        lease_expires_at: Date | null;
        raw_hex: string | null;
      }
    | undefined;
}

export const sleep = (ms: number): Promise<void> => new Promise((r) => setTimeout(r, ms));

/** Superset of the columns the ingest tests select; each query fills the ones it names. */
export interface Row {
  text: string;
  content_hash: string;
  raw_hex: string;
  media_type: string;
  structure: { blocks: unknown[] };
  parse_issues: { code: string }[];
  locator: Record<string, unknown>;
  scheme: string;
  value: string;
  d: string;
  has_raw: boolean;
}
