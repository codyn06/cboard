import { createHash, randomUUID } from "node:crypto";
import { WAKE_BUDGET_MS, retryWake, type WakeOptions } from "./wake.js";
import { readHeads, type HeadStore } from "./cache.js";
import type { Contribution, EdgeInput, Receipt, Result, Snapshot } from "./model.js";

export class GraphHttpError extends Error {
  constructor(readonly status: number) {
    super(`Graph HTTP ${String(status)}`);
  }
}
const LOCAL_HOSTS = ["127.0.0.1", "localhost", "[::1]"];
export class GraphToolError extends Error {
  constructor(
    readonly tool: string,
    readonly code: string,
  ) {
    super(`Graph MCP ${tool}: ${code}`);
  }
}

export interface ContextApiOptions extends WakeOptions {
  /** Mirror of the heads read at the previous sync; reconcile then fetches only what changed. */
  heads?: HeadStore;
}

export class ContextApi {
  private readonly base: string;
  private readonly mcp: string;
  private readonly wake: WakeOptions;
  private readonly heads: HeadStore | undefined;
  private readonly server: string;
  constructor(
    server: string,
    private readonly project: string,
    private readonly token: string,
    { heads, ...wake }: ContextApiOptions = {},
  ) {
    this.heads = heads;
    this.server = server;
    const url = new URL(server);
    if (
      url.username ||
      url.password ||
      url.search ||
      url.hash ||
      !["http:", "https:"].includes(url.protocol)
    )
      throw new Error("Invalid server URL");
    if (url.protocol === "http:" && !["127.0.0.1", "localhost", "[::1]"].includes(url.hostname))
      throw new Error("Remote servers require HTTPS");
    if (!/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(project))
      throw new Error("Project must be a UUID");
    const root = server.replace(/\/$/, "");
    this.base = `${root}/v1/graph/projects/${project}`;
    this.mcp = `${root}/mcp`;
    // A sleeping hosted service needs a minute or so to wake; a local graph is up or it is not.
    this.wake = { budgetMs: LOCAL_HOSTS.includes(url.hostname) ? 0 : WAKE_BUDGET_MS, ...wake };
  }
  /** Retries a request while the hosted service wakes; announces that once per client. */
  private waking<T>(attempt: (timeoutMs: number) => Promise<T>): Promise<T> {
    return retryWake(attempt, this.wake);
  }
  private async request<T>(path: string): Promise<T> {
    return this.waking(async (timeoutMs) => {
      const response = await fetch(this.base + path, {
        redirect: "error",
        signal: AbortSignal.timeout(timeoutMs),
        headers: { authorization: `Bearer ${this.token}` },
      });
      if (!response.ok) throw new GraphHttpError(response.status);
      return (await response.json()) as T;
    });
  }
  /**
   * Writes go through the MCP submit_contribution tool: the CDN firewall in front of the hosted
   * service blocks code-sync payloads on the REST contribution route (Cloudflare 403 "Blocked").
   */
  private async callTool<T>(name: string, args: Record<string, unknown>): Promise<T> {
    const response = await this.waking(async (timeoutMs) => {
      const res = await fetch(this.mcp, {
        method: "POST",
        redirect: "error",
        signal: AbortSignal.timeout(timeoutMs),
        headers: {
          authorization: `Bearer ${this.token}`,
          "content-type": "application/json",
          accept: "application/json, text/event-stream",
        },
        body: JSON.stringify({
          jsonrpc: "2.0",
          id: 1,
          method: "tools/call",
          params: { name, arguments: args },
        }),
      });
      if (!res.ok) throw new GraphHttpError(res.status);
      return res;
    });
    const reply = (await response.json()) as {
      error?: { message?: string };
      result?: { isError?: boolean; content?: { text?: string }[] };
    };
    const text = reply.result?.content?.[0]?.text;
    if (reply.error || typeof text !== "string")
      throw new Error(`Graph MCP ${name}: ${reply.error?.message ?? "malformed response"}`);
    const payload = JSON.parse(text) as { code?: string; truncated?: boolean; data?: T };
    if (reply.result?.isError) throw new GraphToolError(name, payload.code ?? "error");
    if (payload.truncated || payload.data === undefined)
      throw new Error(`Graph MCP ${name}: response truncated`);
    return payload.data;
  }
  /** True when the server has recorded this contribution (it was applied or deliberately returned). */
  async contributionRecorded(id: string): Promise<boolean> {
    try {
      await this.callTool("get_contribution_status", {
        project_id: this.project,
        contribution_id: id,
      });
      return true;
    } catch (error) {
      if (error instanceof GraphToolError && error.code === "NOT_FOUND") return false;
      throw error;
    }
  }
  async query(filters: Record<string, string>): Promise<Result> {
    return this.request(`/query?${new URLSearchParams(filters)}`);
  }
  async all(filters: Record<string, string>): Promise<Result> {
    const nodes: Result["nodes"] = [];
    const edges = new Map<string, Result["edges"][number]>();
    let cursor: string | undefined;
    // Pages are separate snapshots: the oldest one is the revision the whole read is good for.
    let revision = Number.POSITIVE_INFINITY;
    const seen = new Set<string>();
    do {
      const page = await this.query({ ...filters, limit: "300", ...(cursor ? { cursor } : {}) });
      nodes.push(...page.nodes);
      page.edges.forEach((e) => edges.set(e.id, e));
      revision = Math.min(revision, page.revision);
      cursor = page.nextCursor;
      if (page.truncated && !cursor)
        throw new Error("Graph response truncated without continuation");
      if (cursor && seen.has(cursor)) throw new Error("Repeated graph cursor");
      if (cursor) seen.add(cursor);
    } while (cursor);
    return { nodes, edges: [...edges.values()], revision, truncated: false };
  }
  async submit(body: Contribution): Promise<Receipt> {
    const result = await this.callTool<Receipt>("submit_contribution", {
      project_id: this.project,
      // Encoded so the hosted CDN firewall cannot match source excerpts as attacks (#65).
      contribution_b64: Buffer.from(JSON.stringify(body)).toString("base64"),
    });
    if (result.status !== "applied")
      throw new Error(
        `Contribution returned; batch applied nothing: ${JSON.stringify(result.conflicts)}`,
      );
    return result;
  }
  async nodeEdges(id: string): Promise<Result["edges"]> {
    const edges: Result["edges"] = [];
    let cursor: string | undefined;
    do {
      const page = await this.request<{
        edges: Result["edges"];
        truncated: boolean;
        nextEdgeCursor?: string;
      }>(`/nodes/${id}?include_inactive=true${cursor ? `&edge_cursor=${cursor}` : ""}`);
      edges.push(...page.edges);
      if (page.truncated && !page.nextEdgeCursor)
        throw new Error("Node edges truncated without continuation");
      cursor = page.nextEdgeCursor;
    } while (cursor);
    return edges;
  }
  /** Edges of a namespace: active ones, or with `since` every head written after that revision. */
  async allEdges(
    namespace: string,
    since?: number,
  ): Promise<{ edges: Result["edges"]; revision: number }> {
    const edges: Result["edges"] = [];
    let cursor: string | undefined;
    let revision = Number.POSITIVE_INFINITY;
    const seen = new Set<string>();
    do {
      const page = await this.request<{
        edges: Result["edges"];
        truncated: boolean;
        nextCursor?: string;
        revision: number;
      }>(
        `/edges?${new URLSearchParams({
          namespace,
          limit: "300",
          ...(since === undefined ? {} : { include_inactive: "true", since: String(since) }),
          ...(cursor ? { cursor } : {}),
        })}`,
      );
      edges.push(...page.edges);
      revision = Math.min(revision, page.revision);
      cursor = page.nextCursor;
      if (page.truncated && !cursor) throw new Error("Edge list truncated without continuation");
      if (cursor && seen.has(cursor)) throw new Error("Repeated edge cursor");
      if (cursor) seen.add(cursor);
    } while (cursor);
    return { edges, revision };
  }
  private headKey(kind: string, namespace: string) {
    return `${kind}|${this.server}|${this.project}|${namespace}`;
  }
  /** Active nodes of a namespace, refreshed from the head cache by revision when there is one. */
  nodeHeads(namespace: string): Promise<{ rows: Result["nodes"]; steady: boolean }> {
    return readHeads(this.heads, this.headKey("nodes", namespace), async (since) => {
      const read = await this.all(
        since === undefined
          ? { namespace }
          : { namespace, include_inactive: "true", since: String(since) },
      );
      return { rows: read.nodes, revision: read.revision };
    });
  }
  /**
   * Active edges of a namespace, refreshed from the head cache by revision when there is one.
   * `fresh` reads them in full: a full read hides edges of inactive nodes, so once a node is
   * revived its unchanged edges reappear without a newer revision for a delta to find.
   */
  async edgeHeads(namespace: string, fresh = false): Promise<Result["edges"]> {
    const read = await readHeads(
      this.heads,
      this.headKey("edges", namespace),
      async (since) => {
        const read = await this.allEdges(namespace, since);
        return { rows: read.edges, revision: read.revision };
      },
      fresh,
    );
    return read.rows;
  }
}

// Leave room for defaults filled by the server before it checks the 200,000-byte limit.
const BATCH_BYTES = 180_000;
// The server accepts at most 200 items and 200,000 bytes per contribution; the byte budget above
// usually binds first for nodes with long bodies.
export const BATCH_ITEMS = 200;
const EDGE_BATCH_ITEMS = 200;
const WRITE_CONCURRENCY = 3;
/**
 * Runs tasks with at most `limit` in flight, starting them in order. After a failure no new task
 * starts; in-flight ones finish and the first error is thrown. Results keep input order.
 */
export async function pool<T, R>(
  items: T[],
  run: (item: T) => Promise<R>,
  limit = WRITE_CONCURRENCY,
): Promise<R[]> {
  const results: R[] = new Array<R>(items.length);
  let next = 0;
  let failure: { error: unknown } | undefined;
  const worker = async () => {
    while (!failure && next < items.length) {
      const i = next++;
      try {
        results[i] = await run(items[i] as T);
      } catch (error) {
        failure ??= { error };
      }
    }
  };
  await Promise.all(Array.from({ length: Math.min(limit, items.length) }, worker));
  if (failure) throw failure.error;
  return results;
}
export function chunks<T>(
  items: T[],
  make: (items: T[]) => Contribution,
  maxItems = BATCH_ITEMS,
): T[][] {
  const result: T[][] = [];
  let current: T[] = [];
  for (const item of items) {
    const candidate = [...current, item];
    if (
      candidate.length > maxItems ||
      Buffer.byteLength(JSON.stringify(make(candidate))) > BATCH_BYTES
    ) {
      if (!current.length) throw new Error("Single contribution item exceeds 200KB");
      result.push(current);
      current = [item];
      if (Buffer.byteLength(JSON.stringify(make(current))) > BATCH_BYTES)
        throw new Error("Single contribution item exceeds 200KB");
    } else current = candidate;
  }
  if (current.length) result.push(current);
  return result;
}
/**
 * A failure that suggests the transaction did not commit. A PostgreSQL statement timeout reaches
 * the client through the MCP tool wrapper as HTTP 200 with isError and the code "INTERNAL" (the raw
 * 57014/"timeout" text is never exposed), so that exact code is matched. HTTP 5xx only comes from a
 * gateway or proxy in front of the server.
 * Known race: after a 502/504 the server may still commit after get_contribution_status returned
 * NOT_FOUND; the halves then hit conflicts and the run stops. That is safe but not self-healing.
 */
function isRolledBack(error: unknown): boolean {
  if (error instanceof GraphHttpError) return error.status >= 500;
  return error instanceof GraphToolError && error.code === "INTERNAL";
}
/**
 * Submits one batch. On a server error or statement timeout the batch is retried once as two
 * halves, but only after the server confirms it never recorded the original contribution. A
 * failure of either half propagates and stops the run. Returns one receipt per submitted piece.
 */
export async function submitBatch<T>(
  api: ContextApi,
  group: T[],
  make: (items: T[]) => Contribution,
): Promise<{ items: T[]; receipt: Receipt }[]> {
  const whole = make(group);
  try {
    return [{ items: group, receipt: await api.submit(whole) }];
  } catch (error) {
    if (group.length < 2 || !isRolledBack(error)) throw error;
    if (await api.contributionRecorded(whole.contributionId)) throw error;
    const mid = Math.ceil(group.length / 2);
    const out: { items: T[]; receipt: Receipt }[] = [];
    for (const half of [group.slice(0, mid), group.slice(mid)])
      out.push({ items: half, receipt: await api.submit(make(half)) });
    return out;
  }
}
function stable(value: unknown): string {
  const sort = (v: unknown): unknown =>
    Array.isArray(v)
      ? v.map(sort)
      : v && typeof v === "object"
        ? Object.fromEntries(
            Object.entries(v)
              .sort(([a], [b]) => a.localeCompare(b))
              .map(([k, x]) => [k, sort(x)]),
          )
        : v;
  return JSON.stringify(sort(value));
}
/** A commit-only change is not a content change (#145); the repository node keeps it for the lag brief. */
const withoutCommit = (locators: readonly object[]) =>
  locators.map((p) => ({ ...p, commit: undefined }));
const comparable = (n: Snapshot["nodes"][number]) =>
  stable([
    n.title,
    n.body,
    n.status ?? null,
    n.properties,
    n.derivation,
    n.type === "repository" ? n.provenance : withoutCommit(n.provenance),
  ]);
const edgeKey = (e: Pick<EdgeInput, "type" | "from" | "to" | "properties">) =>
  stable([
    e.type,
    e.from,
    e.to,
    e.properties.contextNamespace ?? null,
    e.type === "amends" ? (e.properties.scope ?? null) : null,
  ]);

/** Up to this many absent keys get individual lookups; more use the project-wide types scan. */
const KEY_LOOKUP_MAX = 50;
const KEY_LOOKUP_CONCURRENCY = 5;

/**
 * The head cache is a mirror refreshed from the server by revision, and the server stays
 * authoritative: a doubtful cache is dropped for a full read, never trusted.
 */
export async function reconcile(
  api: ContextApi,
  snapshot: Snapshot,
  namespace: string,
  supersede = true,
  /** Nodes outside the snapshot (other namespaces) that edges may point to, by client key. */
  anchors = new Map<string, string>(),
) {
  // Active heads only: history is not re-downloaded on every sync (#145).
  const { rows: existing, steady } = await api.nodeHeads(namespace);
  const byKey = new Map(existing.map((n) => [n.clientKey, n]));
  // Absent keys are new, superseded/withdrawn in this namespace (revived below), or legacy nodes
  // outside the namespace with the same client key. A few are looked up by key; many use one
  // project-wide scan of the snapshot's node types, so a first sync costs pages, not N requests.
  const absent = new Set(
    snapshot.nodes.filter((n) => !byKey.has(n.clientKey)).map((n) => n.clientKey),
  );
  if (absent.size) {
    const candidates = new Map<string, (typeof existing)[number][]>();
    const offer = (n: (typeof existing)[number]) => {
      if (absent.has(n.clientKey))
        candidates.set(n.clientKey, [...(candidates.get(n.clientKey) ?? []), n]);
    };
    if (absent.size <= KEY_LOOKUP_MAX) {
      const keys = [...absent];
      for (let start = 0; start < keys.length; start += KEY_LOOKUP_CONCURRENCY) {
        const results = await Promise.all(
          keys
            .slice(start, start + KEY_LOOKUP_CONCURRENCY)
            .map((client_key) => api.all({ client_key, include_inactive: "true" })),
        );
        for (const { nodes } of results) nodes.forEach(offer);
      }
    } else {
      const types = [...new Set(snapshot.nodes.map((n) => n.type))].join(",");
      (await api.all({ types, include_inactive: "true" })).nodes.forEach(offer);
    }
    for (const [key, list] of candidates) {
      const inside = list.filter((n) => n.namespace === namespace);
      const pool = inside.length ? inside : list;
      const [only] = pool;
      if (pool.length > 1 || !only) throw new Error(`Ambiguous client key ${key}`);
      byKey.set(key, only);
    }
  }
  const ids = new Map([...anchors, ...[...byKey].map(([key, n]) => [key, n.id] as const)]);
  const desired = new Set(snapshot.nodes.map((n) => n.clientKey));
  const revisions: Contribution["revisions"] = [];
  const fresh = snapshot.nodes.filter((n) => !byKey.has(n.clientKey));
  for (const n of snapshot.nodes) {
    const old = byKey.get(n.clientKey);
    if (old && (comparable(n) !== comparable(old) || old.lifecycle !== "active"))
      revisions.push({
        nodeId: old.id,
        expectedRevision: old.revision,
        title: n.title,
        body: n.body,
        ...(n.status ? { status: n.status } : {}),
        properties: n.properties,
        provenance: n.provenance,
        derivation: n.derivation,
        lifecycle: "active",
      });
  }
  if (supersede)
    for (const old of existing)
      if (!desired.has(old.clientKey) && old.lifecycle === "active")
        revisions.push({
          nodeId: old.id,
          expectedRevision: old.revision,
          lifecycle: "superseded",
          reason: "Absent from repository snapshot",
          provenance: old.provenance,
        });
  let contributions = 0;
  const empty = (): Contribution => ({
    contributionId: randomUUID(),
    summary: "Deterministic repository context sync",
    nodes: [],
    edges: [],
    revisions: [],
    edgeRevisions: [],
  });
  // Each phase finishes before the next starts; batches inside a phase are independent.
  const nodeBatches = await pool(
    chunks(fresh, (nodes) => ({ ...empty(), nodes })),
    (batch) => submitBatch(api, batch, (nodes) => ({ ...empty(), nodes })),
  );
  for (const { items: group, receipt } of nodeBatches.flat()) {
    contributions++;
    if (receipt.nodeIds.length !== group.length) throw new Error("Receipt node mapping incomplete");
    group.forEach((n, i) => {
      const id = receipt.nodeIds[i];
      if (!id) throw new Error("Missing node receipt id");
      ids.set(n.clientKey, id);
    });
  }
  contributions += (
    await pool(
      chunks(revisions, (revisions) => ({ ...empty(), revisions })),
      (batch) => submitBatch(api, batch, (revisions) => ({ ...empty(), revisions })),
    )
  ).flat().length;
  // A revived node (here or elsewhere) can bring back edges no delta reports: read them in full.
  const revived =
    !steady ||
    snapshot.nodes.some((n) => (byKey.get(n.clientKey)?.lifecycle ?? "active") !== "active");
  const currentEdges = new Map((await api.edgeHeads(namespace, revived)).map((e) => [e.id, e]));
  const desiredEdges = snapshot.edges.map((e) => {
    const from = ids.get(e.from),
      to = ids.get(e.to);
    if (!from || !to) throw new Error("Unresolved edge endpoint");
    return { ...e, from, to, properties: { ...e.properties, contextNamespace: namespace } };
  });
  const grouped = new Map<string, EdgeInput>();
  for (const edge of desiredEdges) {
    const key = edgeKey(edge);
    const old = grouped.get(key);
    if (old) {
      if (stable(old.properties) !== stable(edge.properties) || old.derivation !== edge.derivation)
        throw new Error("Ambiguous duplicate relationship metadata");
      old.provenance.push(...edge.provenance);
    } else grouped.set(key, { ...edge, provenance: [...edge.provenance] });
  }
  const edges = [...grouped.values()].map((edge) => {
    const sources = new Map<string, EdgeInput["provenance"][number]>();
    for (const locator of edge.provenance) {
      const key = stable([locator.repo, locator.commit, locator.path]);
      const old = sources.get(key);
      sources.set(
        key,
        old
          ? {
              ...locator,
              startLine: Math.min(old.startLine, locator.startLine),
              endLine: Math.max(old.endLine, locator.endLine),
            }
          : locator,
      );
    }
    return {
      ...edge,
      provenance: [...sources.values()].sort((a, b) => stable(a).localeCompare(stable(b))),
    };
  });
  const active = new Set(
    [...currentEdges.values()].filter((e) => e.lifecycle === "active").map(edgeKey),
  );
  const wanted = new Set(edges.map(edgeKey));
  const missing = edges.filter((e) => !active.has(edgeKey(e)));
  contributions += (
    await pool(
      chunks(missing, (edges) => ({ ...empty(), edges }), EDGE_BATCH_ITEMS),
      (batch) => submitBatch(api, batch, (edges) => ({ ...empty(), edges })),
    )
  ).flat().length;
  const activeByKey = new Map<string, Result["edges"][number]>();
  const duplicateIds = new Set<string>();
  for (const edge of [...currentEdges.values()]
    .filter((e) => e.lifecycle === "active" && e.properties.contextNamespace === namespace)
    .sort((a, b) => a.id.localeCompare(b.id))) {
    const key = edgeKey(edge);
    if (activeByKey.has(key)) duplicateIds.add(edge.id);
    else activeByKey.set(key, edge);
  }
  const updated: Contribution["edgeRevisions"] = [];
  for (const edge of edges) {
    const old = activeByKey.get(edgeKey(edge));
    if (
      old &&
      stable([withoutCommit(old.provenance), old.derivation, old.properties]) !==
        stable([withoutCommit(edge.provenance), edge.derivation, edge.properties])
    )
      updated.push({
        edgeId: old.id,
        expectedRevision: old.revision,
        provenance: edge.provenance,
        derivation: edge.derivation,
        properties: edge.properties,
        lifecycle: "active",
        reason: "Repository snapshot metadata changed",
      });
  }
  const edgeRevisions: Contribution["edgeRevisions"] = [...currentEdges.values()]
    .filter(
      (e) =>
        e.lifecycle === "active" &&
        e.properties.contextNamespace === namespace &&
        (!wanted.has(edgeKey(e)) || duplicateIds.has(e.id)),
    )
    .map((e) => ({
      edgeId: e.id,
      expectedRevision: e.revision,
      provenance: e.provenance,
      lifecycle: "superseded",
      reason: duplicateIds.has(e.id)
        ? "Duplicate relationship consolidated with retained provenance"
        : "Absent from repository snapshot",
    }))
    .concat(updated);
  contributions += (
    await pool(
      chunks(edgeRevisions, (edgeRevisions) => ({ ...empty(), edgeRevisions }), EDGE_BATCH_ITEMS),
      (batch) => submitBatch(api, batch, (edgeRevisions) => ({ ...empty(), edgeRevisions })),
    )
  ).flat().length;
  return {
    contributions,
    digest: createHash("sha256").update(JSON.stringify(snapshot)).digest("hex"),
  };
}
