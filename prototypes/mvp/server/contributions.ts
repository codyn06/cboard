/* eslint-disable @typescript-eslint/no-unnecessary-condition -- validates untrusted runtime input typed as trusted */
import type {
  ActivityEntry,
  Conflict,
  ContributionInput,
  ContributionReceipt,
  Creator,
  GraphEdge,
  GraphNode,
  Principal,
  Provenance,
} from "../shared/types";
import { HttpError } from "./errors";
import { MAX_BODY_BYTES, NODE_TYPE_MAP, RELATION_SET, layerOf } from "./graph";
import { can } from "./policy";
import { newId, type Store } from "./store";

export const MAX_BATCH_ITEMS = 200;

export function normalize(s: string): string {
  return s
    .toLowerCase()
    .replace(/[^\p{L}\p{N}\s]/gu, " ")
    .replace(/\s+/g, " ")
    .trim();
}

function keysOf(title: string, aliases: string[]): Set<string> {
  const keys = new Set<string>();
  for (const k of [title, ...aliases]) {
    const n = normalize(k);
    if (n) keys.add(n);
  }
  return keys;
}

function byteLength(s: string): number {
  return Buffer.byteLength(s, "utf8");
}

function validProvenance(p: unknown): p is Provenance[] {
  return (
    Array.isArray(p) &&
    p.every(
      (x) =>
        typeof x === "object" &&
        x !== null &&
        typeof (x as Provenance).kind === "string" &&
        typeof (x as Provenance).ref === "string",
    )
  );
}

export function creatorFor(
  store: Store,
  principal: Extract<Principal, { kind: "agent" }>,
): Creator {
  const token = store.getToken(principal.tokenId);
  return {
    tokenId: principal.tokenId,
    label: token?.label ?? principal.tokenId,
    userId: principal.userId,
  };
}

/**
 * Validate and (if conflict-free) atomically apply a contribution. No authorisation here:
 * callers (submitContribution, seed) decide who may call. ANY conflict returns the whole
 * contribution and applies nothing. Idempotent per contributionId.
 */
export function runContribution(
  store: Store,
  creator: Creator,
  projectId: string,
  input: ContributionInput,
): ContributionReceipt {
  const contributionId =
    typeof input.contributionId === "string" && input.contributionId
      ? input.contributionId
      : newId("contrib");
  const prior = store.state.contributions[contributionId];
  if (prior) {
    if (prior.projectId !== projectId) {
      throw new HttpError(
        409,
        "CONTRIBUTION_ID_IN_USE",
        "contributionId is used by another project.",
      );
    }
    return prior.receipt; // idempotent replay
  }

  const conflicts: Conflict[] = [];
  const conflict = (
    code: Conflict["code"],
    path: string,
    message: string,
    existing?: GraphNode,
  ): void => {
    const c: Conflict = { code, path, message };
    if (existing) c.existing = existing;
    conflicts.push(c);
  };

  const nodes = Array.isArray(input.nodes) ? input.nodes : [];
  const edges = Array.isArray(input.edges) ? input.edges : [];
  const revisions = Array.isArray(input.revisions) ? input.revisions : [];
  if (
    (input.nodes !== undefined && !Array.isArray(input.nodes)) ||
    (input.edges !== undefined && !Array.isArray(input.edges)) ||
    (input.revisions !== undefined && !Array.isArray(input.revisions))
  ) {
    conflict("SCHEMA", "", "nodes, edges and revisions must be arrays.");
  }
  if (nodes.length + edges.length + revisions.length > MAX_BATCH_ITEMS) {
    conflict(
      "TOO_LARGE",
      "",
      `At most ${String(MAX_BATCH_ITEMS)} nodes+edges+revisions per contribution.`,
    );
  }
  if (nodes.length + edges.length + revisions.length === 0 && conflicts.length === 0) {
    conflict("SCHEMA", "", "Contribution is empty.");
  }

  const existingNodes = store.nodesOf(projectId);
  const existingById = new Map(existingNodes.map((n) => [n.id, n] as const));
  const refs = new Map<string, number>(); // ref -> node index
  const batchKeys: { type: string; keys: Set<string>; index: number }[] = [];

  if (conflicts.every((c) => c.code !== "TOO_LARGE")) {
    nodes.forEach((n, i) => {
      const path = `nodes[${String(i)}]`;
      if (typeof n !== "object" || n === null) {
        conflict("SCHEMA", path, "Node must be an object.");
        return;
      }
      if (typeof n.title !== "string" || !n.title.trim()) {
        conflict("SCHEMA", `${path}.title`, "title is required.");
      }
      if (typeof n.type !== "string" || !NODE_TYPE_MAP.has(n.type)) {
        conflict("INVALID_TYPE", `${path}.type`, `Unknown node type ${JSON.stringify(n.type)}.`);
      }
      if (
        n.body !== undefined &&
        (typeof n.body !== "string" || byteLength(n.body) > MAX_BODY_BYTES)
      ) {
        conflict(
          "TOO_LARGE",
          `${path}.body`,
          `body must be a string of at most ${String(MAX_BODY_BYTES)} bytes.`,
        );
      }
      if (
        n.aliases !== undefined &&
        (!Array.isArray(n.aliases) || n.aliases.some((a) => typeof a !== "string"))
      ) {
        conflict("SCHEMA", `${path}.aliases`, "aliases must be an array of strings.");
      }
      if (n.provenance !== undefined && !validProvenance(n.provenance)) {
        conflict("SCHEMA", `${path}.provenance`, "provenance entries need kind and ref.");
      }
      if (n.ref !== undefined) {
        if (typeof n.ref !== "string" || !n.ref)
          conflict("SCHEMA", `${path}.ref`, "ref must be a non-empty string.");
        else if (refs.has(n.ref))
          conflict("SCHEMA", `${path}.ref`, `Duplicate ref ${n.ref} in batch.`);
        else refs.set(n.ref, i);
      }
      // Duplicate detection (exact normalized title/alias match of the same type).
      if (typeof n.title === "string" && typeof n.type === "string") {
        const aliases = Array.isArray(n.aliases)
          ? n.aliases.filter((a): a is string => typeof a === "string")
          : [];
        const keys = keysOf(n.title, aliases);
        const dup = existingNodes.find(
          (e) =>
            e.type === n.type &&
            (intersects(keys, keysOf(e.title, e.aliases)) ||
              (typeof n.clientKey === "string" && e.clientKey === n.clientKey)),
        );
        if (dup) {
          conflict(
            "DUPLICATE_ENTITY",
            path,
            `Same-type node "${dup.title}" (${dup.id}) already exists.`,
            dup,
          );
        }
        const earlier = batchKeys.find((b) => b.type === n.type && intersects(keys, b.keys));
        if (earlier) {
          conflict(
            "DUPLICATE_ENTITY",
            path,
            `Duplicates nodes[${String(earlier.index)}] in the same batch.`,
          );
        }
        batchKeys.push({ type: n.type, keys, index: i });
      }
    });

    edges.forEach((e, i) => {
      const path = `edges[${String(i)}]`;
      if (typeof e !== "object" || e === null) {
        conflict("SCHEMA", path, "Edge must be an object.");
        return;
      }
      if (typeof e.type !== "string" || !RELATION_SET.has(e.type)) {
        conflict("INVALID_RELATION", `${path}.type`, `Unknown relation ${JSON.stringify(e.type)}.`);
      }
      if (e.provenance !== undefined && !validProvenance(e.provenance)) {
        conflict("SCHEMA", `${path}.provenance`, "provenance entries need kind and ref.");
      }
      for (const end of ["from", "to"] as const) {
        const v = e[end];
        if (typeof v !== "string" || !v)
          conflict("SCHEMA", `${path}.${end}`, `${end} is required.`);
        else if (!refs.has(v) && !existingById.has(v)) {
          conflict(
            "MISSING_ENDPOINT",
            `${path}.${end}`,
            `No node or batch ref ${JSON.stringify(v)}.`,
          );
        }
      }
    });

    revisions.forEach((r, i) => {
      const path = `revisions[${String(i)}]`;
      if (typeof r !== "object" || r === null) {
        conflict("SCHEMA", path, "Revision must be an object.");
        return;
      }
      const cur = existingById.get(r.nodeId);
      if (!cur) {
        conflict("MISSING_ENDPOINT", `${path}.nodeId`, `No node ${r.nodeId} in this project.`);
        return;
      }
      if (typeof r.expectedRevision !== "number" || r.expectedRevision !== cur.revision) {
        conflict(
          "STALE_REVISION",
          path,
          `Expected revision ${String(r.expectedRevision)}, current is ${String(cur.revision)}.`,
          cur,
        );
      }
      if (
        r.body !== undefined &&
        (typeof r.body !== "string" || byteLength(r.body) > MAX_BODY_BYTES)
      ) {
        conflict(
          "TOO_LARGE",
          `${path}.body`,
          `body must be at most ${String(MAX_BODY_BYTES)} bytes.`,
        );
      }
      if (r.title !== undefined && (typeof r.title !== "string" || !r.title.trim())) {
        conflict("SCHEMA", `${path}.title`, "title must be non-empty.");
      }
      if (typeof r.title === "string" || Array.isArray(r.aliases)) {
        const keys = keysOf(r.title ?? cur.title, r.aliases ?? cur.aliases);
        const dup = existingNodes.find(
          (e) =>
            e.id !== cur.id && e.type === cur.type && intersects(keys, keysOf(e.title, e.aliases)),
        );
        if (dup)
          conflict("DUPLICATE_ENTITY", path, `Would duplicate "${dup.title}" (${dup.id}).`, dup);
      }
    });
  }

  const at = new Date().toISOString();
  const counts = { nodes: nodes.length, edges: edges.length, revisions: revisions.length };
  let receipt: ContributionReceipt;

  if (conflicts.length > 0) {
    receipt = {
      contributionId,
      status: "returned",
      createdNodeIds: {},
      createdEdgeIds: [],
      updatedNodeIds: [],
      conflicts,
    };
  } else {
    const createdNodeIds: Record<string, string> = {};
    const refToId = new Map<string, string>();
    const contribProv: Provenance = { kind: "contribution", ref: contributionId };
    nodes.forEach((n, i) => {
      const id = newId("n");
      const node: GraphNode = {
        id,
        projectId,
        type: n.type,
        title: n.title.trim(),
        body: n.body ?? "",
        aliases: n.aliases ?? [],
        layer: layerOf(n.type) ?? "research",
        provenance: [...(n.provenance ?? []), contribProv],
        createdBy: creator,
        revision: 1,
        createdAt: at,
        updatedAt: at,
      };
      if (n.status) node.status = n.status;
      if (n.derivation) node.derivation = n.derivation;
      if (n.clientKey) node.clientKey = n.clientKey;
      store.state.nodes[id] = node;
      createdNodeIds[n.ref ?? `nodes[${String(i)}]`] = id;
      if (n.ref) refToId.set(n.ref, id);
    });
    const createdEdgeIds: string[] = [];
    const resolve = (v: string): string => refToId.get(v) ?? v;
    for (const e of edges) {
      const from = resolve(e.from);
      const to = resolve(e.to);
      const dup = store
        .edgesOf(projectId)
        .some((x) => x.type === e.type && x.from === from && x.to === to);
      if (dup) continue; // exact duplicate edge: silently skipped
      const id = newId("e");
      const edge: GraphEdge = {
        id,
        projectId,
        type: e.type,
        from,
        to,
        provenance: [...(e.provenance ?? []), contribProv],
        createdBy: creator,
        revision: 1,
      };
      store.state.edges[id] = edge;
      createdEdgeIds.push(id);
    }
    const updatedNodeIds: string[] = [];
    for (const r of revisions) {
      const cur = store.state.nodes[r.nodeId];
      if (!cur) continue;
      const next: GraphNode = {
        ...cur,
        revision: cur.revision + 1,
        updatedAt: at,
        provenance: [...cur.provenance, contribProv],
      };
      if (r.title !== undefined) next.title = r.title.trim();
      if (r.body !== undefined) next.body = r.body;
      if (r.status !== undefined) next.status = r.status;
      if (r.aliases !== undefined) next.aliases = r.aliases;
      store.state.nodes[r.nodeId] = next;
      updatedNodeIds.push(r.nodeId);
    }
    receipt = { contributionId, status: "applied", createdNodeIds, createdEdgeIds, updatedNodeIds };
  }

  const userName = store.getUser(creator.userId)?.name ?? creator.userId;
  const entry: ActivityEntry = {
    contributionId,
    projectId,
    at,
    agentLabel: creator.label,
    userName,
    status: receipt.status,
    summary: typeof input.summary === "string" ? input.summary.slice(0, 500) : "",
    counts,
    conflicts: receipt.conflicts ?? [],
  };
  store.state.activity.push(entry);
  store.state.contributions[contributionId] = { projectId, at, receipt };
  store.save();
  return receipt;
}

function intersects(a: Set<string>, b: Set<string>): boolean {
  for (const x of a) if (b.has(x)) return true;
  return false;
}

/** Authorised entry point: only agent principals may submit; humans never write the graph. */
export function submitContribution(
  store: Store,
  principal: Principal,
  projectId: string,
  input: ContributionInput,
): ContributionReceipt {
  const d = can(store, principal, "graph.contribute", { projectId });
  if (!d.allow) throw new HttpError(d.status, d.code, d.message);
  if (principal.kind !== "agent")
    throw new HttpError(403, "FORBIDDEN", "Agent principal required.");
  if (typeof input !== "object" || input === null)
    throw new HttpError(400, "SCHEMA", "Body must be an object.");
  return runContribution(store, creatorFor(store, principal), projectId, input);
}

export function getContributionStatus(
  store: Store,
  principal: Principal,
  contributionId: string,
): ContributionReceipt & { projectId: string; at: string } {
  const c = store.state.contributions[contributionId];
  if (!c) throw new HttpError(404, "NOT_FOUND", "Not found.");
  const d = can(store, principal, "graph.read", { projectId: c.projectId });
  if (!d.allow) throw new HttpError(d.status, d.code, d.message);
  return {
    ...redactReceipt(store, principal, c.projectId, c.receipt),
    projectId: c.projectId,
    at: c.at,
  };
}

function canReadContext(store: Store, principal: Principal, projectId: string): boolean {
  return can(store, principal, "graph.read_context", { projectId }).allow;
}

function redactReceipt(
  store: Store,
  principal: Principal,
  projectId: string,
  r: ContributionReceipt,
): ContributionReceipt {
  if (canReadContext(store, principal, projectId) || !r.conflicts) return r;
  return { ...r, conflicts: redactConflicts(r.conflicts) };
}

function redactConflicts(list: Conflict[]): Conflict[] {
  return list.map((c) => {
    if (c.existing?.layer !== "project_context") return c;
    const rest = { ...c, message: "Duplicates a private node." };
    delete rest.existing;
    return rest;
  });
}

export function listActivity(
  store: Store,
  principal: Principal,
  projectId: string,
): ActivityEntry[] {
  const d = can(store, principal, "graph.read", { projectId });
  if (!d.allow) throw new HttpError(d.status, d.code, d.message);
  const ctx = canReadContext(store, principal, projectId);
  return store.state.activity
    .filter((a) => a.projectId === projectId)
    .map((a) => (ctx ? a : { ...a, conflicts: redactConflicts(a.conflicts) }))
    .sort((a, b) => b.at.localeCompare(a.at));
}
