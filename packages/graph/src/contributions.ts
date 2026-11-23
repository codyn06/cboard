import { createHash } from "node:crypto";
import { AccessError, AccessService, type GraphPrincipal } from "@cboard/access";
import { newId } from "@cboard/contracts";
import { pgCode } from "@cboard/postgres";
import type pg from "pg";
import { isKnowledgeType, statusInVocabulary, STATUS_VOCABULARY } from "./guide.js";
import { documentPageProblems, MAX_PAGES, parseCitations, uncitedParagraphs } from "./documents.js";
import { NODE_LAYERS } from "./registry.js";
import { NODE_COLUMNS } from "./visibility.js";

import {
  contributionSchema,
  BODY_LIMIT,
  DOCUMENT_PAGE_BODY_LIMIT,
  GraphError,
  type Contribution,
  type ContributionReceipt,
  type Conflict,
  type ContributionWarning,
} from "./types.js";

// Contribution validation reads the stored node, without the visibility CTE additions.
const currentNodeColumns = NODE_COLUMNS.filter(
  (c) => c !== "layer" && c !== "provenance" && c !== "is_public",
)
  .map((c) => `n.${c}`)
  .join(",");

type NodeInput = Contribution["nodes"][number];
type Revision = Contribution["revisions"][number];
interface CurrentNode {
  id: string;
  revision: number;
  type: keyof typeof NODE_LAYERS;
  title: string;
  body: string;
  status: string | null;
  aliases: string[];
  properties: Record<string, unknown>;
  derivation: string;
  lifecycle: string;
  namespace: string;
  client_key: string | null;
  merged_into: string | null;
  reason: string | null;
}
interface CurrentEdge {
  id: string;
  revision: number;
  type: string;
  from_id: string;
  to_id: string;
  properties: Record<string, unknown>;
  derivation: string;
  lifecycle: string;
  reason: string | null;
}
const normalize = (text: string) =>
  text.normalize("NFKC").toLowerCase().trim().replace(/\s+/g, " ");
const MAX_BYTES = 200_000;
const MAX_ITEMS = 200;
const PROBABLE_DUPLICATE = 0.88;
/**
 * One set-based statement for all same-type pairs (i < j) whose titles are probable duplicates,
 * instead of one round trip per pair. Returns "i,j" keys; titles are already normalized.
 */
async function similarPairs(
  client: pg.PoolClient,
  items: { type: string; title: string }[],
): Promise<Set<string>> {
  if (items.length < 2) return new Set();
  const rows = await client.query<{ i: number; j: number }>(
    `SELECT (a.ord-1)::int AS i, (b.ord-1)::int AS j
     FROM unnest($1::text[],$2::text[]) WITH ORDINALITY AS a(type,title,ord)
     JOIN unnest($1::text[],$2::text[]) WITH ORDINALITY AS b(type,title,ord)
       ON a.type=b.type AND a.ord<b.ord
     WHERE similarity(a.title,b.title)>=$3`,
    [items.map((x) => x.type), items.map((x) => x.title), PROBABLE_DUPLICATE],
  );
  return new Set(rows.rows.map((r) => `${String(r.i)},${String(r.j)}`));
}
const uuid = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
function digest(value: unknown): string {
  function sorted(v: unknown): unknown {
    if (Array.isArray(v)) return v.map(sorted);
    if (v && typeof v === "object")
      return Object.fromEntries(
        Object.entries(v)
          .sort(([a], [b]) => a.localeCompare(b))
          .map(([k, item]) => [k, sorted(item)]),
      );
    return v;
  }
  return createHash("sha256")
    .update(JSON.stringify(sorted(value)))
    .digest("hex");
}
/** Receipts stored before warnings existed have no `warnings` key. */
type StoredReceipt = Omit<ContributionReceipt, "warnings"> & { warnings?: ContributionWarning[] };
function stored(receipt: StoredReceipt): ContributionReceipt {
  return { ...receipt, warnings: receipt.warnings ?? [] };
}
function conflict(code: string, message: string, item?: number): Conflict {
  return { code, message, ...(item === undefined ? {} : { item }) };
}

/** Deterministic Reviewer. Only this service's atomic contribution transaction writes graph records. */
export class ContributionService {
  constructor(
    readonly pool: pg.Pool,
    readonly access: AccessService,
  ) {}

  private async transaction<T>(fn: (client: pg.PoolClient) => Promise<T>): Promise<T> {
    for (let attempt = 0; attempt < 3; attempt++) {
      const client = await this.pool.connect();
      let discard = false;
      try {
        await client.query("BEGIN ISOLATION LEVEL SERIALIZABLE");
        const result = await fn(client);
        await client.query("COMMIT");
        return result;
      } catch (error) {
        // A failed ROLLBACK (e.g. queued behind a statement that hit the client-side query
        // timeout) leaves the session mid-transaction, holding the project lock: destroy it.
        discard = await client.query("ROLLBACK").then(
          () => false,
          () => true,
        );
        if (pgCode(error) !== "40001" || attempt === 2) throw error;
      } finally {
        client.release(discard);
      }
    }
    throw new GraphError(503, "RETRY", "Contribution transaction must be retried.");
  }

  async getContributionStatus(
    principal: GraphPrincipal,
    projectId: string,
    contributionId: string,
  ): Promise<ContributionReceipt> {
    await this.access.authorize(principal, projectId, "graph.contribute");
    if (principal.kind !== "agent")
      throw new GraphError(403, "FORBIDDEN", "Agent contribution access required.");
    const r = await this.pool.query<{ receipt: StoredReceipt }>(
      "SELECT receipt FROM graph_contributions WHERE project_id=$1 AND id=$2 AND actor_id=$3",
      [projectId, contributionId, principal.id],
    );
    if (!r.rows[0]) throw new GraphError(404, "NOT_FOUND", "Contribution not found.");
    return stored(r.rows[0].receipt);
  }

  async submitContribution(
    principal: GraphPrincipal,
    projectId: string,
    raw: unknown,
  ): Promise<ContributionReceipt> {
    // Authorization precedes parsing, duplicate checks and replay to avoid resource disclosure.
    await this.access.authorize(principal, projectId, "graph.contribute");
    if (principal.kind !== "agent")
      throw new GraphError(403, "FORBIDDEN", "Only agents contribute to the graph.");
    const requestDigest = digest(raw);
    const parsed = contributionSchema.safeParse(raw);
    if (!parsed.success) {
      return {
        contributionId:
          typeof raw === "object" &&
          raw !== null &&
          "contributionId" in raw &&
          typeof raw.contributionId === "string"
            ? raw.contributionId
            : "invalid",
        status: "returned",
        conflicts: [
          conflict(
            "INVALID_SCHEMA",
            "Contribution does not match the registry/schema or provenance requirements.",
          ),
        ],
        warnings: [],
        nodeIds: [],
        edgeIds: [],
        graphRevision: 0,
      };
    }
    const input = parsed.data;
    return this.transaction(async (client) => {
      await client.query("SELECT pg_advisory_xact_lock(hashtextextended($1::uuid::text,0))", [
        projectId,
      ]);
      await this.access.authorize(principal, projectId, "graph.contribute", client);
      const auth = await client.query<{ scopes: string[] }>(
        `SELECT g.scopes FROM access_tokens t JOIN agent_grants g ON g.id=t.grant_id WHERE t.id=$1`,
        [principal.tokenId],
      );
      const scopes = auth.rows[0]?.scopes ?? [];
      const old = await client.query<{
        actor_id: string;
        digest: string;
        receipt: StoredReceipt;
      }>("SELECT actor_id,digest,receipt FROM graph_contributions WHERE project_id=$1 AND id=$2", [
        projectId,
        input.contributionId,
      ]);
      const sequence = await client.query<{ revision: string }>(
        "SELECT revision::text FROM graph_sequences WHERE project_id=$1",
        [projectId],
      );
      const head = Number(sequence.rows[0]?.revision ?? 0);
      if (old.rows[0]) {
        if (old.rows[0].actor_id === principal.id && old.rows[0].digest === requestDigest)
          return stored(old.rows[0].receipt);
        return {
          contributionId: input.contributionId,
          status: "returned",
          conflicts: [conflict("IDEMPOTENCY_KEY_REUSED", "Contribution id is already used.")],
          warnings: [],
          nodeIds: [],
          edgeIds: [],
          graphRevision: head,
        };
      }
      const conflicts: Conflict[] = [];
      const count =
        input.nodes.length +
        input.edges.length +
        input.revisions.length +
        input.edgeRevisions.length;
      if (count === 0 || count > MAX_ITEMS || Buffer.byteLength(JSON.stringify(raw)) > MAX_BYTES)
        conflicts.push(
          conflict("SIZE_LIMIT", "Contribution must contain 1–200 items and fit the byte budget."),
        );
      if (input.baseRevision !== undefined && input.baseRevision !== head)
        conflicts.push(conflict("STALE_BASE", "Graph revision changed."));
      const refs = new Map<string, string>();
      const newNodes = input.nodes.map((node) => ({ node, id: newId() }));
      for (const { node, id } of newNodes) {
        if (node.ref && refs.has(node.ref))
          conflicts.push(conflict("INVALID_REFERENCE", "Duplicate temporary node reference."));
        if (node.ref) refs.set(node.ref, id);
      }
      const resolve = (id: string) => refs.get(id) ?? id;
      for (const edge of input.edges)
        for (const endpoint of [edge.from, edge.to])
          if (!refs.has(endpoint) && !uuid.test(endpoint))
            conflicts.push(
              conflict("INVALID_RELATION", "Endpoint must be a UUID or a contribution reference."),
            );
      const projected = new Map<string, CurrentNode>();
      const revisions = new Map<string, { before: CurrentNode; revision: Revision }>();
      const revisionIds = input.revisions.map((n) => n.nodeId);
      const endpointIds = [
        ...new Set([
          ...input.edges.flatMap((e) => [resolve(e.from), resolve(e.to)]),
          ...revisionIds,
          ...input.revisions.flatMap((r) => (r.mergedInto ? [r.mergedInto] : [])),
          ...input.edgeRevisions.flatMap((e) => [e.from, e.to].filter((v): v is string => !!v)),
        ]),
      ].filter((id) => uuid.test(id));
      const existing = await client.query<CurrentNode>(
        `SELECT ${currentNodeColumns} FROM graph_node_heads h JOIN graph_nodes n USING(project_id,id,revision)
        WHERE h.project_id=$1 AND h.id=ANY($2::uuid[])`,
        [projectId, endpointIds],
      );
      for (const node of existing.rows) projected.set(node.id, node);
      for (const { node, id } of newNodes)
        projected.set(id, {
          id,
          revision: 1,
          ...node,
          status: node.status ?? null,
          lifecycle: "active",
          client_key: node.clientKey ?? null,
          merged_into: null,
          reason: null,
        });
      for (const [i, revision] of input.revisions.entries()) {
        const before = projected.get(revision.nodeId);
        if (!before || revisions.has(revision.nodeId)) {
          conflicts.push(conflict("INVALID_TARGET", "Revision target unavailable or repeated.", i));
          continue;
        }
        if (before.revision !== revision.expectedRevision)
          conflicts.push({
            ...conflict("STALE_REVISION", "Node revision changed.", i),
            currentRevision: before.revision,
          });
        if (revision.lifecycle === "withdrawn" && !revision.reason?.trim())
          conflicts.push(conflict("WITHDRAW_REASON", "Withdrawal requires a reason.", i));
        if (
          revision.lifecycle === "merged_into" &&
          (!revision.mergedInto ||
            revision.mergedInto === revision.nodeId ||
            !projected.has(revision.mergedInto))
        )
          conflicts.push(
            conflict(
              "INVALID_MERGE",
              "A merge requires a different existing target in the same project.",
              i,
            ),
          );
        const finalLifecycle = revision.lifecycle ?? before.lifecycle;
        const finalRedirect = revision.mergedInto ?? before.merged_into;
        if ((finalLifecycle === "merged_into") !== !!finalRedirect)
          conflicts.push(
            conflict("INVALID_MERGE", "A redirect is valid only for a merged node.", i),
          );
        if (
          before.lifecycle === "merged_into" &&
          revision.lifecycle &&
          revision.lifecycle !== "merged_into"
        )
          conflicts.push(conflict("INVALID_MERGE", "Merged nodes retain their redirect.", i));
        revisions.set(revision.nodeId, { before, revision });
        projected.set(revision.nodeId, {
          ...before,
          title: revision.title ?? before.title,
          body: revision.body ?? before.body,
          status: revision.status ?? before.status,
          aliases: revision.aliases ?? before.aliases,
          properties: revision.properties ?? before.properties,
          derivation: revision.derivation ?? before.derivation,
          lifecycle: revision.lifecycle ?? before.lifecycle,
          revision: before.revision + 1,
        });
      }
      for (const [i, { before, revision }] of [...revisions.values()].entries()) {
        const finalLifecycle = revision.lifecycle ?? before.lifecycle;
        const finalRedirect = revision.mergedInto ?? before.merged_into;
        if (finalLifecycle === "merged_into" && finalRedirect) {
          const target = projected.get(finalRedirect);
          if (!target || target.type !== before.type || target.lifecycle !== "active")
            conflicts.push(
              conflict("INVALID_MERGE", "A merge requires an active target of the same type.", i),
            );
          const incident = await client.query<CurrentEdge>(
            `SELECT e.* FROM graph_edge_heads h JOIN graph_edges e USING(project_id,id,revision) WHERE e.project_id=$1 AND (e.from_id=$2 OR e.to_id=$2) AND e.lifecycle='active'`,
            [projectId, before.id],
          );
          for (const edge of incident.rows) {
            if (
              edge.type === "contradicts" &&
              (edge.from_id === finalRedirect || edge.to_id === finalRedirect)
            )
              conflicts.push(
                conflict("INVALID_MERGE", "Contradictory claims must remain separate.", i),
              );
            if (
              !input.edgeRevisions.some(
                (r) =>
                  r.edgeId === edge.id &&
                  r.expectedRevision === edge.revision &&
                  (r.type ?? edge.type) === edge.type &&
                  (r.lifecycle ?? edge.lifecycle) === "active" &&
                  (r.from ?? edge.from_id) ===
                    (edge.from_id === before.id ? finalRedirect : edge.from_id) &&
                  (r.to ?? edge.to_id) === (edge.to_id === before.id ? finalRedirect : edge.to_id),
              )
            )
              conflicts.push(
                conflict(
                  "INVALID_MERGE",
                  "Explicit edge revisions must preserve and redirect incident relationships.",
                  i,
                ),
              );
          }
        }
      }
      // One probe for every node against existing heads (was one query per node).
      const probes = [
        ...newNodes.map(({ node, id }, i) => ({ key: `n${String(i)}`, node, id })),
        ...[...revisions.values()].flatMap(({ revision }, i) => {
          const after = projected.get(revision.nodeId);
          return after ? [{ key: `r${String(i)}`, node: after, id: after.id }] : [];
        }),
      ];
      const duplicated = new Set<string>();
      if (probes.length) {
        // Parallel text arrays (not JSON): node-pg text parameters tolerate lone surrogates.
        const names = probes.flatMap(({ key, node }) =>
          [node.title, ...node.aliases].map((n) => [key, normalize(n)] as const),
        );
        const found = await client.query<{ k: string }>(
          `SELECT DISTINCT q.k
          FROM unnest($2::text[],$3::text[],$4::text[],$5::text[]) AS q(k,id,type,title)
          JOIN (graph_node_heads h JOIN graph_nodes n USING(project_id,id,revision)) ON n.project_id=$1
          WHERE n.id::text<>q.id AND n.type=q.type AND (
            EXISTS(SELECT 1 FROM unnest($6::text[],$7::text[]) AS nm(k,name) WHERE nm.k=q.k AND (
              lower(regexp_replace(trim(normalize(n.title,NFKC)),'\\s+',' ','g'))=nm.name
              OR EXISTS(SELECT 1 FROM unnest(n.aliases) a WHERE lower(regexp_replace(trim(normalize(a,NFKC)),'\\s+',' ','g'))=nm.name)))
            OR similarity(lower(normalize(n.title,NFKC)),q.title)>=$8)`,
          [
            projectId,
            probes.map((p) => p.key),
            probes.map((p) => p.id),
            probes.map((p) => p.node.type),
            probes.map((p) => normalize(p.node.title)),
            names.map(([k]) => k),
            names.map(([, n]) => n),
            PROBABLE_DUPLICATE,
          ],
        );
        for (const r of found.rows) duplicated.add(r.k);
      }
      const validateNode = (
        node: NodeInput | (CurrentNode & { provenance?: unknown }),
        item: number,
        probe: string,
      ) => {
        const layer = NODE_LAYERS[node.type];
        const page = node.type === "document_page";
        if (Buffer.byteLength(JSON.stringify(node)) > (page ? 40_000 : 32_000))
          conflicts.push(conflict("SIZE_LIMIT", "Node exceeds the complete record budget.", item));
        if (
          !scopes.includes("graph:contribute") &&
          (layer !== "project_context" || !scopes.includes("graph:context"))
        )
          conflicts.push(
            conflict("SCOPE_DENIED", "Contribution includes content outside the grant.", item),
          );
        if (
          Buffer.byteLength(node.body) > (page ? DOCUMENT_PAGE_BODY_LIMIT : BODY_LIMIT) ||
          Buffer.byteLength(JSON.stringify(node.properties)) > 8192
        )
          conflicts.push(conflict("SIZE_LIMIT", "Node content exceeds its byte limit.", item));
        if (duplicated.has(probe))
          conflicts.push(
            conflict(
              "DUPLICATE_ENTITY",
              "A probable duplicate exists; query authorized graph content before resubmitting.",
              item,
            ),
          );
      };
      const newPairs = await similarPairs(
        client,
        newNodes.map(({ node }) => ({ type: node.type, title: normalize(node.title) })),
      );
      for (const [i, { node, id }] of newNodes.entries()) {
        validateNode(node, i, `n${String(i)}`);
        if (node.clientKey) {
          const identity = await client.query(
            "SELECT 1 FROM graph_identities WHERE project_id=$1 AND namespace=$2 AND client_key=$3",
            [projectId, node.namespace, node.clientKey],
          );
          if (identity.rowCount)
            conflicts.push(conflict("DUPLICATE_ENTITY", "Client key already exists.", i));
        }
        for (const [j, { node: other, id: otherId }] of newNodes.slice(0, i).entries()) {
          const sameKey =
            node.clientKey &&
            node.namespace === other.namespace &&
            node.clientKey === other.clientKey;
          const overlap =
            node.type === other.type &&
            [other.title, ...other.aliases]
              .map(normalize)
              .some((s) => [node.title, ...node.aliases].map(normalize).includes(s));
          if (otherId !== id && (sameKey || overlap || newPairs.has(`${String(j)},${String(i)}`)))
            conflicts.push(
              conflict("DUPLICATE_ENTITY", "Contribution contains duplicate entities.", i),
            );
        }
      }
      for (const [i, { revision }] of [...revisions.values()].entries()) {
        const after = projected.get(revision.nodeId);
        if (after) validateNode({ ...after, provenance: revision.provenance }, i, `r${String(i)}`);
      }
      const changedNodes = [...newNodes.map((n) => n.id), ...revisions.keys()]
        .map((id) => projected.get(id))
        .filter((n): n is CurrentNode => !!n);
      const changedPairs = await similarPairs(
        client,
        changedNodes.map((n) => ({ type: n.type, title: normalize(n.title) })),
      );
      for (let i = 0; i < changedNodes.length; i++)
        for (const [j, other] of changedNodes.slice(0, i).entries()) {
          const current = changedNodes[i];
          if (!current || current.type !== other.type) continue;
          const names = [current.title, ...current.aliases].map(normalize);
          const overlap = [other.title, ...other.aliases]
            .map(normalize)
            .some((n) => names.includes(n));
          if (overlap || changedPairs.has(`${String(j)},${String(i)}`))
            conflicts.push(
              conflict(
                "DUPLICATE_ENTITY",
                "Final contribution state contains duplicate identities.",
                i,
              ),
            );
        }
      const validateEdge = (
        edge: { type: string; from: string; to: string; properties: Record<string, unknown> },
        item: number,
      ) => {
        const from = projected.get(resolve(edge.from));
        const to = projected.get(resolve(edge.to));
        if (!from || !to) {
          conflicts.push(conflict("INVALID_RELATION", "Relationship endpoint unavailable.", item));
          return;
        }
        if (
          !scopes.includes("graph:contribute") &&
          (NODE_LAYERS[from.type] !== "project_context" ||
            NODE_LAYERS[to.type] !== "project_context")
        )
          conflicts.push(conflict("SCOPE_DENIED", "Relationship outside extractor scope.", item));
        if (
          edge.type === "tests" &&
          !(from.type === "acceptance_criterion" && ["task", "requirement"].includes(to.type))
        )
          conflicts.push(
            conflict("INVALID_RELATION", "tests requires criterion → task/requirement.", item),
          );
        if (
          edge.type === "amends" &&
          !(
            from.type === "decision" &&
            to.type === "decision" &&
            typeof edge.properties.scope === "string" &&
            edge.properties.scope.trim() &&
            typeof edge.properties.rationale === "string" &&
            edge.properties.rationale.trim()
          )
        )
          conflicts.push(
            conflict("INVALID_RELATION", "amends requires decisions, scope and rationale.", item),
          );
        if (edge.type === "calls" && (from.type !== "symbol" || to.type !== "symbol"))
          conflicts.push(conflict("INVALID_RELATION", "calls requires symbol endpoints.", item));
        if (
          edge.type === "supersedes" &&
          ["status_update", "handoff_note"].includes(from.type) &&
          from.type !== to.type
        )
          conflicts.push(
            conflict(
              "INVALID_RELATION",
              "Status/handoff supersession must keep the same type.",
              item,
            ),
          );
        if (
          to.type === "document_page" &&
          !(edge.type === "part_of" && from.type === "document_page")
        )
          conflicts.push(
            conflict(
              "INVALID_RELATION",
              "Only a document page may be part_of another page; nothing else may point at a page.",
              item,
            ),
          );
        if (edge.from === edge.to || resolve(edge.from) === resolve(edge.to))
          conflicts.push(conflict("INVALID_RELATION", "Self relationships are not allowed.", item));
      };
      for (const [i, edge] of input.edges.entries()) {
        if (Buffer.byteLength(JSON.stringify(edge)) > 32000)
          conflicts.push(conflict("SIZE_LIMIT", "Edge exceeds the complete record budget.", i));
        validateEdge(edge, i);
      }
      const oldEdges = new Map<string, CurrentEdge>();
      if (input.edgeRevisions.length) {
        const result = await client.query<CurrentEdge>(
          `SELECT e.* FROM graph_edge_heads h JOIN graph_edges e USING(project_id,id,revision) WHERE h.project_id=$1 AND h.id=ANY($2::uuid[])`,
          [projectId, input.edgeRevisions.map((e) => e.edgeId)],
        );
        for (const edge of result.rows) oldEdges.set(edge.id, edge);
        const moreIds = result.rows.flatMap((e) => [e.from_id, e.to_id]);
        const more = await client.query<CurrentNode>(
          `SELECT ${currentNodeColumns} FROM graph_node_heads h JOIN graph_nodes n USING(project_id,id,revision) WHERE h.project_id=$1 AND h.id=ANY($2::uuid[])`,
          [projectId, moreIds],
        );
        for (const node of more.rows) if (!projected.has(node.id)) projected.set(node.id, node);
      }
      const seenEdges = new Set<string>();
      for (const [i, revision] of input.edgeRevisions.entries()) {
        const oldEdge = oldEdges.get(revision.edgeId);
        if (!oldEdge || seenEdges.has(revision.edgeId)) {
          conflicts.push(conflict("INVALID_TARGET", "Edge target unavailable or repeated.", i));
          continue;
        }
        seenEdges.add(revision.edgeId);
        if (oldEdge.revision !== revision.expectedRevision)
          conflicts.push(conflict("STALE_REVISION", "Edge revision changed.", i));
        if (revision.lifecycle === "withdrawn" && !revision.reason?.trim())
          conflicts.push(conflict("WITHDRAW_REASON", "Withdrawal requires a reason.", i));
        validateEdge(
          {
            type: revision.type ?? oldEdge.type,
            from: revision.from ?? oldEdge.from_id,
            to: revision.to ?? oldEdge.to_id,
            properties: revision.properties ?? oldEdge.properties,
          },
          i,
        );
      }
      // New status notes explicitly retire their predecessor; no content is silently edited.
      for (const { node, id } of newNodes.filter(({ node }) =>
        ["status_update", "handoff_note"].includes(node.type),
      )) {
        const current = await client.query<{ id: string }>(
          `SELECT n.id FROM graph_node_heads h JOIN graph_nodes n USING(project_id,id,revision) WHERE h.project_id=$1 AND n.type=$2 AND n.lifecycle='active'`,
          [projectId, node.type],
        );
        for (const previous of current.rows)
          if (
            !input.edges.some(
              (e) =>
                e.type === "supersedes" && resolve(e.from) === id && resolve(e.to) === previous.id,
            ) ||
            !input.revisions.some((r) => r.nodeId === previous.id && r.lifecycle === "superseded")
          )
            conflicts.push(
              conflict(
                "SUPERSESSION_REQUIRED",
                "A new status/handoff note must explicitly supersede active predecessors.",
              ),
            );
      }
      const pageWarnings = await this.documentRules(
        client,
        projectId,
        input,
        newNodes,
        projected,
        resolve,
        conflicts,
      );
      const publish = await this.publishRules(
        client,
        principal,
        projectId,
        input,
        newNodes,
        projected,
      );
      const receipt: ContributionReceipt = {
        contributionId: input.contributionId,
        status: conflicts.length ? "returned" : "applied",
        conflicts,
        warnings: [
          ...this.warnings(input, newNodes, projected, resolve),
          ...pageWarnings,
          ...publish.warnings,
        ],
        nodeIds: [],
        edgeIds: [],
        graphRevision: conflicts.length ? head : head + 1,
      };
      if (!conflicts.length) {
        const next = head + 1;
        for (const { node, id } of newNodes) {
          await client.query(
            "INSERT INTO graph_node_heads(project_id,id,revision) VALUES($1,$2,1)",
            [projectId, id],
          );
          await this.writeNode(
            client,
            projectId,
            id,
            1,
            node,
            principal.id,
            input.contributionId,
            next,
          );
          if (node.clientKey)
            await client.query(
              "INSERT INTO graph_identities(project_id,id,namespace,client_key) VALUES($1,$2,$3,$4)",
              [projectId, id, node.namespace, node.clientKey],
            );
          receipt.nodeIds.push(id);
        }
        for (const { before, revision } of revisions.values()) {
          await client.query(
            "UPDATE graph_node_heads SET revision=revision+1 WHERE project_id=$1 AND id=$2 AND revision=$3",
            [projectId, before.id, before.revision],
          );
          await this.writeNode(
            client,
            projectId,
            before.id,
            before.revision + 1,
            {
              ...before,
              ...revision,
              type: before.type,
              title: revision.title ?? before.title,
              body: revision.body ?? before.body,
              aliases: revision.aliases ?? before.aliases,
              properties: revision.properties ?? before.properties,
              derivation: revision.derivation ?? before.derivation,
              lifecycle: revision.lifecycle ?? before.lifecycle,
              reason: revision.reason ?? before.reason ?? undefined,
              status: revision.status ?? before.status ?? undefined,
              clientKey: before.client_key ?? undefined,
              namespace: before.namespace,
              mergedInto: revision.mergedInto ?? before.merged_into ?? undefined,
            },
            principal.id,
            input.contributionId,
            next,
          );
          receipt.nodeIds.push(before.id);
        }
        for (const op of publish.ops)
          if (op.value)
            await client.query(
              "INSERT INTO graph_node_public(project_id,node_id,set_by_kind,set_by,graph_revision) VALUES($1,$2,'agent',$3,$4) ON CONFLICT DO NOTHING",
              [projectId, op.id, principal.id, next],
            );
          else
            await client.query("DELETE FROM graph_node_public WHERE project_id=$1 AND node_id=$2", [
              projectId,
              op.id,
            ]);
        for (const edge of input.edges) {
          const id = newId();
          await client.query(
            "INSERT INTO graph_edge_heads(project_id,id,revision) VALUES($1,$2,1)",
            [projectId, id],
          );
          await this.writeEdge(
            client,
            projectId,
            id,
            1,
            { ...edge, from: resolve(edge.from), to: resolve(edge.to) },
            principal.id,
            input.contributionId,
            next,
          );
          receipt.edgeIds.push(id);
        }
        for (const revision of input.edgeRevisions) {
          const previous = oldEdges.get(revision.edgeId);
          if (!previous) throw new GraphError(500, "INVALID_STATE", "Missing validated edge.");
          await client.query(
            "UPDATE graph_edge_heads SET revision=revision+1 WHERE project_id=$1 AND id=$2 AND revision=$3",
            [projectId, previous.id, previous.revision],
          );
          await this.writeEdge(
            client,
            projectId,
            previous.id,
            previous.revision + 1,
            {
              type: revision.type ?? previous.type,
              from: revision.from ?? previous.from_id,
              to: revision.to ?? previous.to_id,
              properties: revision.properties ?? previous.properties,
              derivation: revision.derivation ?? previous.derivation,
              lifecycle: revision.lifecycle ?? previous.lifecycle,
              provenance: revision.provenance,
              ...((revision.reason ?? previous.reason)
                ? { reason: revision.reason ?? previous.reason ?? "" }
                : {}),
            },
            principal.id,
            input.contributionId,
            next,
          );
          receipt.edgeIds.push(previous.id);
        }
        await client.query(
          "INSERT INTO graph_sequences(project_id,revision) VALUES($1,$2) ON CONFLICT(project_id) DO UPDATE SET revision=EXCLUDED.revision",
          [projectId, next],
        );
      }
      await client.query(
        "INSERT INTO graph_contributions(project_id,id,actor_id,digest,receipt,graph_revision) VALUES($1,$2,$3,$4,$5,$6)",
        [
          projectId,
          input.contributionId,
          principal.id,
          requestDigest,
          receipt,
          receipt.graphRevision,
        ],
      );
      return receipt;
    });
  }

  /**
   * Publish gate (#192): the optional `public` flag on new nodes and revisions. Applied with the
   * contribution when the caller holds graph.publish and the node is hand-written; otherwise the rest
   * of the contribution still applies and a PUBLIC_NOT_ALLOWED warning says why the flag was ignored.
   */
  private async publishRules(
    client: pg.PoolClient,
    principal: GraphPrincipal,
    projectId: string,
    input: Contribution,
    newNodes: { node: NodeInput; id: string }[],
    projected: Map<string, CurrentNode>,
  ): Promise<{ ops: { id: string; value: boolean }[]; warnings: ContributionWarning[] }> {
    const asked: {
      field: "nodes" | "revisions";
      item: number;
      id: string;
      value: boolean;
      handWritten: boolean;
    }[] = [];
    const handWritten = (type: keyof typeof NODE_LAYERS, provenance: { kind: string }[]) =>
      NODE_LAYERS[type] !== "project_context" && !provenance.some((p) => p.kind === "repo");
    for (const [item, { node, id }] of newNodes.entries())
      if (node.public !== undefined)
        asked.push({
          field: "nodes",
          item,
          id,
          value: node.public,
          handWritten: handWritten(node.type, node.provenance),
        });
    const ops: { id: string; value: boolean }[] = [];
    const warnings: ContributionWarning[] = [];
    const refuse = (field: "nodes" | "revisions", item: number, message: string) =>
      warnings.push({ code: "PUBLIC_NOT_ALLOWED", message, field, item });
    const NOT_PUBLISHABLE =
      "Repository-derived and project_context nodes cannot be marked public; the flag was ignored.";
    for (const [item, r] of input.revisions.entries()) {
      const type = projected.get(r.nodeId)?.type;
      if (!type) {
        if (r.public !== undefined)
          refuse("revisions", item, "The revision target is unknown; the public flag was ignored.");
      } else if (!handWritten(type, r.provenance)) {
        // A revision that makes a node repo-derived or project context removes its mark, so a later
        // hand-written revision cannot silently republish it.
        ops.push({ id: r.nodeId, value: false });
        if (r.public === true) refuse("revisions", item, NOT_PUBLISHABLE);
      } else if (r.public !== undefined)
        asked.push({
          field: "revisions",
          item,
          id: r.nodeId,
          value: r.public,
          handWritten: true,
        });
    }
    if (!asked.length) return { ops, warnings };
    let allowed = false;
    try {
      await this.access.authorize(principal, projectId, "graph.publish", client);
      allowed = true;
    } catch (error) {
      if (!(error instanceof AccessError)) throw error;
    }
    for (const a of asked) {
      if (allowed && (a.handWritten || !a.value)) ops.push({ id: a.id, value: a.value });
      else
        refuse(
          a.field,
          a.item,
          allowed
            ? NOT_PUBLISHABLE
            : "Marking nodes public needs an editor-or-higher membership and the graph:contribute scope; the flag was ignored.",
        );
    }
    return { ops, warnings };
  }

  /**
   * Reviewer rules for document_page nodes (ADR 0002). Conflicts (appended to `conflicts`): bad
   * properties, citations that are malformed, unknown, inactive, of another project or pages, and
   * subpages of subpages. Warnings (returned): UNCITED_PARAGRAPH, CITATION_EDGE_MISSING,
   * DOCUMENT_PAGE_CAP. A page is checked when it is new or revised with a new body or properties
   * and stays active. Edges to pages are checked in validateEdge.
   */
  private async documentRules(
    client: pg.PoolClient,
    projectId: string,
    input: Contribution,
    newNodes: { node: NodeInput; id: string }[],
    projected: Map<string, CurrentNode>,
    resolve: (id: string) => string,
    conflicts: Conflict[],
  ): Promise<ContributionWarning[]> {
    const warnings: ContributionWarning[] = [];
    const checked: { id: string; field: "nodes" | "revisions"; item: number }[] = [];
    for (const [i, { node, id }] of newNodes.entries())
      if (node.type === "document_page") checked.push({ id, field: "nodes", item: i });
    for (const [i, r] of input.revisions.entries())
      if (
        projected.get(r.nodeId)?.type === "document_page" &&
        (r.body !== undefined || r.properties !== undefined)
      )
        checked.push({ id: r.nodeId, field: "revisions", item: i });
    const pages = checked.flatMap((c) => {
      const page = projected.get(c.id);
      return page && page.lifecycle === "active" ? [{ ...c, page }] : [];
    });
    const pageEdge = (type: string, from: string, to: string) =>
      type === "part_of" &&
      projected.get(from)?.type === "document_page" &&
      projected.get(to)?.type === "document_page";
    const partOf = input.edges
      .filter((e) => pageEdge(e.type, resolve(e.from), resolve(e.to)))
      .map((e) => ({ child: resolve(e.from), parent: resolve(e.to) }));

    const cited = [...new Set(pages.flatMap(({ page }) => parseCitations(page.body).ids))];
    const known = new Map<string, { type: string; lifecycle: string }>();
    if (cited.length) {
      const found = await client.query<{ id: string; type: string; lifecycle: string }>(
        `SELECT n.id,n.type,n.lifecycle FROM graph_node_heads h JOIN graph_nodes n USING(project_id,id,revision)
        WHERE h.project_id=$1 AND h.id=ANY($2::uuid[])`,
        [projectId, cited],
      );
      for (const row of found.rows) known.set(row.id, row);
      for (const id of cited) {
        const now = projected.get(id);
        if (now && known.has(id)) known.set(id, { type: now.type, lifecycle: now.lifecycle });
      }
    }
    const derived = new Set<string>();
    const pageIds = pages.map((p) => p.id);
    if (pageIds.length) {
      const existing = await client.query<{ from_id: string; to_id: string }>(
        `SELECT e.from_id,e.to_id FROM graph_edge_heads h JOIN graph_edges e USING(project_id,id,revision)
        WHERE e.project_id=$1 AND e.type='derived_from' AND e.lifecycle='active' AND e.from_id=ANY($2::uuid[])`,
        [projectId, pageIds],
      );
      for (const e of existing.rows) derived.add(`${e.from_id}>${e.to_id}`);
      for (const e of input.edges)
        if (e.type === "derived_from") derived.add(`${resolve(e.from)}>${resolve(e.to)}`);
    }
    for (const { id, field, item, page } of pages) {
      const reject = (code: string, message: string) =>
        conflicts.push(conflict(code, message, item));
      for (const problem of documentPageProblems(page.properties))
        reject("INVALID_DOCUMENT_PAGE", problem);
      const { ids, malformed } = parseCitations(page.body);
      for (const token of malformed)
        reject(
          "INVALID_CITATION",
          `Citation "[[cite:${token}]]" must hold a node UUID. A node created in this contribution has no id yet: cite it by revising the page after this contribution applies.`,
        );
      const missingEdge: string[] = [];
      for (const cite of ids) {
        const target = known.get(cite);
        if (!target)
          reject("INVALID_CITATION", `Cited node ${cite} does not exist in this project.`);
        else if (target.lifecycle !== "active")
          reject("INVALID_CITATION", `Cited node ${cite} is ${target.lifecycle}, not active.`);
        else if (target.type === "document_page")
          reject(
            "INVALID_CITATION",
            `Cited node ${cite} is a document page; cite knowledge nodes only.`,
          );
        else if (!derived.has(`${id}>${cite}`)) missingEdge.push(cite);
      }
      if (missingEdge.length)
        warnings.push({
          code: "CITATION_EDGE_MISSING",
          message: `Page cites ${String(missingEdge.length)} node(s) without a derived_from edge from the page: ${missingEdge.slice(0, 5).join(", ")}. Add derived_from edges so graph traversal finds the page.`,
          field,
          item,
        });
      const uncited = uncitedParagraphs(page.body);
      if (uncited.length)
        warnings.push({
          code: "UNCITED_PARAGRAPH",
          message: `${String(uncited.length)} paragraph(s) state no citation: ${uncited
            .slice(0, 3)
            .map((u) => `#${String(u.index)} "${u.text}"`)
            .join(
              "; ",
            )}. Cite a knowledge node with [[cite:<node-uuid>]] after each factual paragraph.`,
          field,
          item,
        });
    }

    // Depth (a subpage has no subpages) and caps, over the final state of the touched documents.
    const docs = [...new Set(pages.map((p) => String(p.page.properties.document)))];
    if (!docs.length && !partOf.length) return warnings;
    const heads = await client.query<{ id: string; doc: string }>(
      `SELECT n.id,n.properties->>'document' doc FROM graph_node_heads h JOIN graph_nodes n USING(project_id,id,revision)
      WHERE h.project_id=$1 AND n.type='document_page' AND n.lifecycle='active' AND n.properties->>'document'=ANY($2::text[])`,
      [projectId, docs],
    );
    const inDoc = new Map<string, string>(heads.rows.map((r) => [r.id, r.doc]));
    for (const { id, page } of pages) inDoc.set(id, String(page.properties.document));
    const relevant = [...new Set([...inDoc.keys(), ...partOf.flatMap((e) => [e.child, e.parent])])];
    const links = await client.query<{ id: string; from_id: string; to_id: string }>(
      `SELECT e.id,e.from_id,e.to_id FROM graph_edge_heads h JOIN graph_edges e USING(project_id,id,revision)
      WHERE e.project_id=$1 AND e.type='part_of' AND e.lifecycle='active'
        AND (e.from_id=ANY($2::uuid[]) OR e.to_id=ANY($2::uuid[]))
        AND EXISTS (SELECT 1 FROM graph_node_heads fh JOIN graph_nodes f USING(project_id,id,revision)
          WHERE fh.project_id=e.project_id AND fh.id=e.from_id AND f.type='document_page')
        AND EXISTS (SELECT 1 FROM graph_node_heads th JOIN graph_nodes t USING(project_id,id,revision)
          WHERE th.project_id=e.project_id AND th.id=e.to_id AND t.type='document_page')`,
      [projectId, relevant],
    );
    const revised = new Set(input.edgeRevisions.map((e) => e.edgeId));
    const parentOf = new Map<string, string>();
    for (const l of links.rows) if (!revised.has(l.id)) parentOf.set(l.from_id, l.to_id);
    for (const e of partOf) parentOf.set(e.child, e.parent);
    for (const [i, e] of input.edges.entries())
      if (pageEdge(e.type, resolve(e.from), resolve(e.to))) {
        const child = resolve(e.from);
        const parent = resolve(e.to);
        if (parentOf.has(parent) || [...parentOf.values()].includes(child))
          conflicts.push(
            conflict(
              "INVALID_RELATION",
              "Document pages nest one level: a subpage cannot have subpages.",
              i,
            ),
          );
      }
    for (const doc of docs) {
      const members = [...inDoc].filter(([, d]) => d === doc).map(([id]) => id);
      const top = members.filter((id) => !parentOf.has(id)).length;
      const first = pages.find((p) => p.page.properties.document === doc);
      if (top > MAX_PAGES)
        warnings.push({
          code: "DOCUMENT_PAGE_CAP",
          message: `Document "${doc}" has ${String(top)} top-level pages; the convention allows ${String(MAX_PAGES)}. Merge pages or move some under a parent.`,
          field: first?.field ?? "nodes",
          item: first?.item ?? 0,
        });
      const children = new Map<string, number>();
      for (const id of members) {
        const parent = parentOf.get(id);
        if (parent) children.set(parent, (children.get(parent) ?? 0) + 1);
      }
      for (const [parent, count] of children)
        if (count > MAX_PAGES)
          warnings.push({
            code: "DOCUMENT_PAGE_CAP",
            message: `Page ${parent} of document "${doc}" has ${String(count)} subpages; the convention allows ${String(MAX_PAGES)}.`,
            field: first?.field ?? "nodes",
            item: first?.item ?? 0,
          });
    }
    return warnings;
  }

  /** Non-blocking authoring guidance; see guide.ts. Never affects whether a contribution applies. */
  private warnings(
    input: Contribution,
    newNodes: { node: NodeInput; id: string }[],
    projected: Map<string, CurrentNode>,
    resolve: (id: string) => string,
  ): ContributionWarning[] {
    const out: ContributionWarning[] = [];
    const touched = new Set(input.edges.flatMap((e) => [resolve(e.from), resolve(e.to)]));
    for (const [i, { node, id }] of newNodes.entries()) {
      if (!isKnowledgeType(node.type) && node.type !== "document_page") continue;
      if (!touched.has(id))
        out.push({
          code: "ORPHAN_NODE",
          message: `New ${node.type} "${node.title}" has no edge in this contribution. Link it to an existing node with a specific relation (answers, implements, tests, part_of, supports, supersedes...).`,
          field: "nodes",
          item: i,
        });
      if (node.type !== "document_page" && !statusInVocabulary(node.type, node.status))
        out.push({
          code: "STATUS_UNKNOWN",
          message: `Status "${String(node.status)}" is not in the ${node.type} vocabulary: ${(STATUS_VOCABULARY[node.type] ?? []).join(", ")}.`,
          field: "nodes",
          item: i,
        });
    }
    for (const [i, revision] of input.revisions.entries()) {
      const after = projected.get(revision.nodeId);
      if (after && revision.status !== undefined && isKnowledgeType(after.type))
        if (!statusInVocabulary(after.type, revision.status))
          out.push({
            code: "STATUS_UNKNOWN",
            message: `Status "${revision.status}" is not in the ${after.type} vocabulary: ${(STATUS_VOCABULARY[after.type] ?? []).join(", ")}.`,
            field: "revisions",
            item: i,
          });
    }
    const weak = (
      field: "edges" | "edgeRevisions",
      i: number,
      type: string | undefined,
      fromId: string | undefined,
      toId: string | undefined,
    ) => {
      if (type !== "mentions" || !fromId || !toId) return;
      const from = projected.get(resolve(fromId));
      const to = projected.get(resolve(toId));
      if (from && to && isKnowledgeType(from.type) && isKnowledgeType(to.type))
        out.push({
          code: "WEAK_RELATION",
          message: `"mentions" between ${from.type} and ${to.type} is weak. Prefer a specific relation: answers, implements, tests, part_of, supports, contradicts, depends_on, derived_from or supersedes.`,
          field,
          item: i,
        });
    };
    for (const [i, edge] of input.edges.entries()) weak("edges", i, edge.type, edge.from, edge.to);
    // An edge revision is checked when it names its endpoints (from/to); otherwise they are
    // unchanged and were already checked when the edge was created.
    for (const [i, edge] of input.edgeRevisions.entries())
      weak("edgeRevisions", i, edge.type, edge.from, edge.to);
    return out;
  }

  private async writeNode(
    client: pg.PoolClient,
    project: string,
    id: string,
    revision: number,
    n: {
      type: string;
      title: string;
      body: string;
      aliases: string[];
      status?: string | undefined;
      namespace: string;
      clientKey?: string | undefined;
      properties: Record<string, unknown>;
      derivation: string;
      provenance: unknown[];
      lifecycle?: string;
      reason?: string | undefined;
      mergedInto?: string | undefined;
    },
    actor: string,
    contribution: string,
    graphRevision: number,
  ) {
    await client.query(
      `INSERT INTO graph_nodes(project_id,id,revision,type,title,body,aliases,status,namespace,client_key,properties,derivation,lifecycle,reason,merged_into,created_by,contribution_id,graph_revision)
      VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18)`,
      [
        project,
        id,
        revision,
        n.type,
        n.title,
        n.body,
        n.aliases,
        n.status ?? null,
        n.namespace,
        n.clientKey ?? null,
        n.properties,
        n.derivation,
        n.lifecycle ?? "active",
        n.reason ?? null,
        n.mergedInto ?? null,
        actor,
        contribution,
        graphRevision,
      ],
    );
    for (const [i, p] of n.provenance.entries())
      await client.query(
        "INSERT INTO graph_node_provenance(project_id,id,revision,ordinal,locator) VALUES($1,$2,$3,$4,$5)",
        [project, id, revision, i, p],
      );
  }
  private async writeEdge(
    client: pg.PoolClient,
    project: string,
    id: string,
    revision: number,
    e: {
      type: string;
      from: string;
      to: string;
      properties: Record<string, unknown>;
      derivation: string;
      provenance: unknown[];
      lifecycle?: string;
      reason?: string;
    },
    actor: string,
    contribution: string,
    graphRevision: number,
  ) {
    await client.query(
      `INSERT INTO graph_edges(project_id,id,revision,type,from_id,to_id,properties,derivation,lifecycle,reason,created_by,contribution_id,graph_revision)
      VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13)`,
      [
        project,
        id,
        revision,
        e.type,
        e.from,
        e.to,
        e.properties,
        e.derivation,
        e.lifecycle ?? "active",
        e.reason ?? null,
        actor,
        contribution,
        graphRevision,
      ],
    );
    for (const [i, p] of e.provenance.entries())
      await client.query(
        "INSERT INTO graph_edge_provenance(project_id,id,revision,ordinal,locator) VALUES($1,$2,$3,$4,$5)",
        [project, id, revision, i, p],
      );
  }
}
