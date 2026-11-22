import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import cytoscape, { type Core } from "cytoscape";
import fcose from "cytoscape-fcose";
import type { GraphNode, GraphEdge, GraphResult } from "@cboard/graph";
import { CanvasNav, canvasNavKey, wheelNavigator } from "../shell/CanvasNav.js";
import { Icon } from "../shell/Icon.js";
import { useCommand } from "../shell/commands.js";
import { navigate, to } from "../shell/route.js";
import {
  CARD,
  PALETTE,
  cardImage,
  dotImage,
  edgeColor,
  glyphImage,
  glyphOf,
  layerName,
  layerTone,
  typeName,
  typeTone,
} from "./cards.js";
import { useTheme } from "../lib/theme.js";
import { graphGet, message } from "./api.js";
import type { ApiClient, MemberRole } from "../lib/http.js";
import { matchNodes, neighbourhood, neighbours } from "./focus.js";
import "./graph.css";

cytoscape.use(fcose);

interface Registry {
  nodeTypes: { type: string; layer: string }[];
  relations: { type: string }[];
}
/**
 * Force-directed layout stays readable up to a few hundred nodes; beyond that a network graph
 * needs filtering first. The view fetches at most this many matching nodes, page by page.
 */
const NODE_LIMIT = 500;
/** Code-derived nodes (thousands per repository) start hidden; the layer pill shows them. */
const HIDDEN_BY_DEFAULT = new Set(["project_context"]);
/** Card titles stay legible down to about this zoom; jumps never zoom out below it. */
const READABLE_ZOOM = 0.85;
/** Below this zoom cards turn into dots (level of detail). */
const DOT_ZOOM = 0.55;
/** From this zoom every relationship shows its label. */
const LABEL_ZOOM = 1.1;
const FIT_PADDING = 64;
const DOT = 72;
const FONT = "system-ui, -apple-system, Segoe UI, Roboto, sans-serif";

/** Landmarks keep a title as dots: the top twentieth by links, and at least 5 links. */
function hubThreshold(degrees: number[]): number {
  if (!degrees.length) return Infinity;
  const sorted = [...degrees].sort((a, b) => b - a);
  return Math.max(5, sorted[Math.floor(sorted.length / 20)] ?? 5);
}
function centreOf(points: Map<string, { x: number; y: number }>): { x: number; y: number } {
  let x = 0;
  let y = 0;
  for (const p of points.values()) {
    x += p.x;
    y += p.y;
  }
  return points.size ? { x: x / points.size, y: y / points.size } : { x: 0, y: 0 };
}
const centre = (instance: Core) => ({ x: instance.width() / 2, y: instance.height() / 2 });
const jitter = (p: { x: number; y: number }, r: number) => ({
  x: p.x + (Math.random() - 0.5) * r,
  y: p.y + (Math.random() - 0.5) * r,
});
/** Everything in view, never larger than natural card size. */
function fitAll(instance: Core): void {
  if (instance.elements().empty()) return;
  instance.fit(undefined, FIT_PADDING);
  if (instance.zoom() > 1) {
    instance.zoom(1);
    instance.center();
  }
}

/**
 * Canvas styles. Cards carry the colour (layer tint, type glyph); ordinary links are quiet
 * grey and unlabelled until they matter (hover, selection, zoomed in).
 */
const graphStyle = (): cytoscape.StylesheetJson => [
  {
    // Cards from the board design: the SVG image carries fill, glyph, type and title.
    selector: "node",
    style: {
      shape: "round-rectangle",
      width: CARD.width,
      height: CARD.height,
      // Opaque body so edges pass under the cards, not through them.
      "background-color": PALETTE.surface,
      "background-opacity": 1,
      "background-image": "data(image)",
      "background-fit": "none",
      "background-width": CARD.width,
      "background-height": CARD.height,
      "background-clip": "none",
      "border-width": 0,
      "transition-property": "opacity",
      "transition-duration": 150,
    },
  },
  {
    // Zoomed out: a circle in the layer colour with the type glyph.
    selector: "node.dot",
    style: {
      shape: "ellipse",
      width: DOT,
      height: DOT,
      "background-opacity": 0,
      "background-image": "data(dot)",
      "background-width": DOT,
      "background-height": DOT,
    },
  },
  {
    // Well-connected dots keep a short title so the overview has landmarks.
    selector: "node.dot[hub = 1]",
    style: {
      label: "data(short)",
      "font-family": FONT,
      "font-size": 56,
      color: PALETTE.ink,
      "text-valign": "bottom",
      "text-margin-y": 10,
      "text-background-color": PALETTE.surface,
      "text-background-opacity": 0.85,
      "text-background-padding": "4px",
      "min-zoomed-font-size": 8,
    },
  },
  {
    selector: "edge",
    style: {
      width: 1.5,
      "curve-style": "straight",
      "line-color": "data(color)",
      "target-arrow-color": "data(color)",
      "target-arrow-shape": "triangle",
      "arrow-scale": 0.8,
      opacity: 0.8,
      "font-size": 10,
      "font-family": FONT,
      color: PALETTE.muted,
      "text-background-color": PALETTE.surface,
      "text-background-opacity": 1,
      "text-background-padding": "2px",
      "text-rotation": "autorotate",
      "min-zoomed-font-size": 7,
    },
  },
  { selector: "edge.far", style: { width: 4, "arrow-scale": 1.2 } },
  { selector: 'edge[relation="contradicts"]', style: { "line-style": "dashed", width: 2 } },
  {
    selector: "edge.labelled, edge.near, edge.hover",
    style: { label: "data(label)", opacity: 1 },
  },
  {
    selector: "edge.hover",
    style: {
      "line-color": PALETTE.accent,
      "target-arrow-color": PALETTE.accent,
      width: 2.4,
      "z-index": 10,
    },
  },
  { selector: "edge.far.hover", style: { width: 6 } },
  {
    selector: "node.hover",
    style: { "border-width": 2, "border-color": PALETTE.accent, "border-opacity": 1 },
  },
  // Focus and context: unrelated elements fade but stay in place.
  { selector: "node.faded", style: { opacity: 0.25 } },
  { selector: "edge.faded", style: { opacity: 0.12 } },
  { selector: "edge.near", style: { width: 2.4 } },
  { selector: "edge.far.near", style: { width: 6 } },
  {
    selector: "node.match",
    style: { "border-width": 3, "border-color": PALETTE.amber, "border-opacity": 1 },
  },
  {
    selector: "node.candidate",
    style: {
      "border-width": 3,
      "border-style": "dashed",
      "border-color": PALETTE.accent,
      "border-opacity": 1,
    },
  },
  {
    selector: "node:selected",
    style: { "border-width": 3, "border-color": PALETTE.accent, "border-opacity": 1 },
  },
];

const reducedMotion = () => window.matchMedia("(prefers-reduced-motion: reduce)").matches;
const duration = () => (reducedMotion() ? 0 : 320);

/**
 * Read-only knowledge graph of one project: filters, the canvas and node details.
 * Research-based controls (cboard graph, question "How should cboard's UI and controls work"):
 * selection fades everything but the neighbourhood, search highlights instead of hiding,
 * the camera moves smoothly, focus mode shows one or two levels around a node, and the canvas
 * can be walked with the keyboard.
 */
export function GraphView(props: {
  projectId: string;
  nodeId: string | null;
  focus: 0 | 1 | 2;
  api: ApiClient;
  /** The project is public: only then does a node's mark matter (publish gate #192). */
  isPublic: boolean;
  selfId: string | null;
  ownerId: string | null;
  archived: boolean;
}) {
  const { projectId, nodeId, focus, api, isPublic, selfId, ownerId, archived } = props;
  const [role, setRole] = useState<MemberRole | null>(null);
  const [visibilityError, setVisibilityError] = useState("");
  const [visibilityPending, setVisibilityPending] = useState(false);
  const [registry, setRegistry] = useState<Registry>({ nodeTypes: [], relations: [] });
  const [graph, setGraph] = useState<GraphResult>({
    nodes: [],
    edges: [],
    revision: 0,
    truncated: false,
  });
  const [types, setTypes] = useState<Set<string>>(new Set());
  const [layers, setLayers] = useState<Set<string>>(new Set());
  const [derivation, setDerivation] = useState("all");
  const [search, setSearch] = useState("");
  const [onlyMatches, setOnlyMatches] = useState(false);
  const [status, setStatus] = useState("");
  const [selected, setSelected] = useState<GraphNode | null>(null);
  const [candidate, setCandidate] = useState<number | null>(null);
  const [trail, setTrail] = useState<string[]>([]);
  const [announce, setAnnounce] = useState("");
  const [filtersOpen, setFiltersOpen] = useState(false);
  const [sheet, setSheet] = useState<"peek" | "half">("half");
  const [error, setError] = useState("");
  const [epoch, setEpoch] = useState(0);
  const { resolved: theme } = useTheme();
  const [zoom, setZoom] = useState<number | null>(null);
  const container = useRef<HTMLDivElement>(null);
  const cy = useRef<Core | null>(null);
  const generation = useRef(0);
  const loadedRevision = useRef<number | null>(null);
  const graphRef = useRef(graph);
  graphRef.current = graph;
  const accessScope = useRef<boolean | undefined>(undefined);
  const accessEpoch = useRef(0);
  /** A node to move the camera to once it is on the canvas. */
  const jumpTo = useRef<string | null>(null);

  const updateAccessScope = useCallback((readContext: boolean | undefined) => {
    const changed = accessScope.current !== undefined && accessScope.current !== readContext;
    accessScope.current = readContext;
    if (changed) {
      ++accessEpoch.current;
      loadedRevision.current = null;
      jumpTo.current = null;
      graphRef.current = { nodes: [], edges: [], revision: 0, truncated: false };
      setGraph(graphRef.current);
      setSelected(null);
      setTrail([]);
    }
    return changed;
  }, []);

  useEffect(() => {
    let live = true;
    void graphGet<{ registry: Registry }>(`projects/${projectId}`).then(
      (data) => {
        if (!live) return;
        setRegistry(data.registry);
        setTypes(new Set(data.registry.nodeTypes.map((t) => t.type)));
        setLayers(
          new Set(
            data.registry.nodeTypes
              .map((t) => t.layer)
              .filter((layer) => !HIDDEN_BY_DEFAULT.has(layer)),
          ),
        );
      },
      (e: unknown) => {
        if (live) setError(message(e));
      },
    );
    return () => {
      live = false;
    };
  }, [projectId]);

  // The role decides whether the visibility toggle shows; the server decides what is allowed.
  // Unknown role (not a member, or the call failed): only the owner may edit.
  useEffect(() => {
    setRole(null);
    if (!isPublic || selfId === null) return;
    let live = true;
    api.accessTokens(projectId).then(
      (r) => {
        if (live) setRole(r.your_role);
      },
      () => {
        if (live) setRole(ownerId === selfId ? "owner" : null);
      },
    );
    return () => {
      live = false;
    };
  }, [api, projectId, isPublic, selfId, ownerId]);

  useEffect(() => {
    setVisibilityError("");
  }, [selected?.id]);

  // Optimistic: the node flips at once and goes back, with a message, when the server refuses.
  const setNodePublic = (node: GraphNode, value: boolean) => {
    const apply = (v: boolean) => {
      const patch = (n: GraphNode) => (n.id === node.id ? { ...n, public: v } : n);
      graphRef.current = { ...graphRef.current, nodes: graphRef.current.nodes.map(patch) };
      setGraph((g) => ({ ...g, nodes: g.nodes.map(patch) }));
      setSelected((s) => (s ? patch(s) : s));
    };
    // One request at a time, so a failure rolls back to the state before that click.
    if (visibilityPending) return;
    setVisibilityPending(true);
    setVisibilityError("");
    apply(value);
    api
      .setNodePublic(projectId, node.id, value)
      .catch((e: unknown) => {
        apply(!value);
        setVisibilityError(`Could not change visibility: ${message(e)}`);
      })
      .finally(() => {
        setVisibilityPending(false);
      });
  };

  // A node in the address (`?node=`), e.g. from a document link, opens its details.
  useEffect(() => {
    if (!nodeId) {
      setSelected(null);
      return;
    }
    if (selected?.id === nodeId) return;
    let live = true;
    const access = accessEpoch.current;
    void graphGet<{ node: GraphNode }>(`projects/${projectId}/nodes/${nodeId}`).then(
      (data) => {
        if (!live || access !== accessEpoch.current) return;
        jumpTo.current = data.node.id;
        setSelected(data.node);
      },
      (e: unknown) => {
        if (live && access === accessEpoch.current) setError(message(e));
      },
    );
    return () => {
      live = false;
    };
    // `selected` is read only to skip a fetch the view already has.
  }, [projectId, nodeId]);

  /** Selects a node (or none) and keeps the address in step. `jump` moves the camera to it. */
  const selectedRef = useRef(selected);
  selectedRef.current = selected;
  const select = useCallback(
    (node: GraphNode | null, how: { jump?: boolean; keepFocus?: boolean } = {}) => {
      const old = selectedRef.current;
      if (!node) setTrail([]);
      else if (old && old.id !== node.id) setTrail((t) => [...t.slice(-19), old.id]);
      setSelected(node);
      setCandidate(null);
      setSheet("half");
      if (node && how.jump) jumpTo.current = node.id;
      navigate(
        to(projectId, "graph", {
          nodeId: node?.id ?? null,
          focus: node && (how.keepFocus ?? true) ? focus : 0,
        }),
        { replace: true },
      );
    },
    [projectId, focus],
  );

  const queryParams = useMemo(() => {
    const allLayers = new Set(registry.nodeTypes.map((t) => t.layer));
    const params = new URLSearchParams({ limit: "300", incident_edges: "true" });
    if (focus && nodeId) {
      // Focus mode: the node and one or two levels of neighbours.
      params.set("node_id", nodeId);
      params.set("depth", String(focus));
    } else {
      if (onlyMatches && search) params.set("text", search);
      if (status) params.set("statuses", status);
      // Filters run on the server, so the node limit applies to matching nodes only.
      if (layers.size < allLayers.size) params.set("layers", [...layers].join(","));
      if (types.size < registry.nodeTypes.length) params.set("types", [...types].join(","));
      if (derivation !== "all") params.set("derivations", derivation);
    }
    return params;
  }, [registry, focus, nodeId, onlyMatches, search, status, layers, types, derivation]);

  const reload = useCallback(async () => {
    if (!registry.nodeTypes.length) return;
    const current = ++generation.current;
    const params = new URLSearchParams(queryParams);
    const nodes = new Map<string, GraphNode>();
    const edges = new Map<string, GraphEdge>();
    let page: GraphResult | undefined;
    let oldestRevision = Number.POSITIVE_INFINITY;
    if (layers.size && types.size) {
      do {
        const previous = page;
        if (previous?.nextCursor) params.set("cursor", previous.nextCursor);
        page = await graphGet<GraphResult>(`projects/${projectId}/query?${params}`);
        if (current !== generation.current) return;
        if (updateAccessScope(page.readContext) && previous) return;
        // A later page can see a write that the earlier pages missed.
        oldestRevision = Math.min(oldestRevision, page.revision);
        for (const n of page.nodes) nodes.set(n.id, n);
        for (const e of page.edges) edges.set(e.id, e);
      } while (page.nextCursor && nodes.size < NODE_LIMIT);
    }
    const kept = [...nodes.values()].slice(0, NODE_LIMIT);
    const ids = new Set(kept.map((n) => n.id));
    const next: GraphResult = {
      nodes: kept,
      // Pages carry incident edges; keep those whose both endpoints were fetched.
      edges: [...edges.values()].filter((e) => ids.has(e.from) && ids.has(e.to)),
      revision: page?.revision ?? 0,
      truncated: !!page?.nextCursor || nodes.size > NODE_LIMIT,
    };
    if (current === generation.current) {
      loadedRevision.current = page ? oldestRevision : null;
      graphRef.current = next;
      setGraph((old) => (JSON.stringify(old) === JSON.stringify(next) ? old : next));
      setSelected((old) => (old ? (next.nodes.find((n) => n.id === old.id) ?? old) : null));
      setError("");
    }
  }, [projectId, registry, queryParams, layers, types, updateAccessScope]);

  const refreshDelta = useCallback(
    async (revision: number) => {
      const previous = graphRef.current;
      // Search/traversal, capped snapshots and readers without context access need authoritative membership.
      // A public node can become invisible through provenance changes without a readable tombstone.
      if (focus || (onlyMatches && search) || previous.truncated || accessScope.current !== true)
        return false;
      const current = generation.current;
      const nodes = new Map<string, GraphNode>();
      const edges = new Map<string, GraphEdge>();
      let head: number | undefined;
      for (const endpoint of ["query", "edges"] as const) {
        const params =
          endpoint === "query" ? new URLSearchParams(queryParams) : new URLSearchParams();
        params.delete("statuses");
        params.delete("derivations");
        // Entering nodes need their unchanged relationships as well as revised edges.
        if (endpoint === "query") params.set("incident_edges", "true");
        params.set("since", String(revision));
        params.set("include_inactive", "true");
        params.set("limit", "300");
        if (queryParams.has("layers")) params.set("layers", queryParams.get("layers") ?? "");
        const cursors = new Set<string>();
        for (let pages = 0; ; pages++) {
          const page = await graphGet<{
            nodes?: GraphNode[];
            edges: GraphEdge[];
            revision: number;
            readContext?: boolean;
            truncated: boolean;
            nextCursor?: string;
          }>(`projects/${projectId}/${endpoint}?${params}`);
          if (current !== generation.current || document.hidden) return true;
          if (endpoint === "query" && updateAccessScope(page.readContext)) return false;
          if (head !== undefined && page.revision !== head) return false;
          head = page.revision;
          if (endpoint === "query") {
            // The API uses one truncation flag for node and incident-edge budgets.
            // A cursor alone cannot prove that all incident relationships were returned.
            if (page.truncated) return false;
            for (const node of page.nodes ?? []) nodes.set(node.id, node);
          }
          for (const edge of page.edges) {
            if ((edges.get(edge.id)?.revision ?? 0) <= edge.revision) edges.set(edge.id, edge);
          }
          // Bound catch-up traffic after a large sync, then reload the current bounded view.
          if (nodes.size > NODE_LIMIT || edges.size > NODE_LIMIT * 4) return false;
          if (!page.truncated) break;
          if (!page.nextCursor || cursors.has(page.nextCursor) || pages >= 7) return false;
          cursors.add(page.nextCursor);
          params.set("cursor", page.nextCursor);
        }
      }
      // Edge pages do not carry scope metadata. Recheck access and the head before applying anything.
      const confirmed = await graphGet<GraphResult>(
        `projects/${projectId}/query?since=${String(head)}&limit=1`,
      );
      if (current !== generation.current || document.hidden) return true;
      if (
        updateAccessScope(confirmed.readContext) ||
        confirmed.readContext !== true ||
        confirmed.revision !== head
      )
        return false;
      const mergedNodes = new Map(previous.nodes.map((node) => [node.id, node]));
      for (const node of nodes.values()) {
        if ((mergedNodes.get(node.id)?.revision ?? 0) > node.revision) continue;
        if (
          node.lifecycle === "active" &&
          types.has(node.type) &&
          layers.has(node.layer) &&
          (!status || status.split(",").some((value) => value === node.status)) &&
          (derivation === "all" || node.derivation === derivation)
        )
          mergedNodes.set(node.id, node);
        else mergedNodes.delete(node.id);
      }
      if (mergedNodes.size > NODE_LIMIT) return false;
      const mergedEdges = new Map(previous.edges.map((edge) => [edge.id, edge]));
      for (const edge of edges.values()) {
        if ((mergedEdges.get(edge.id)?.revision ?? 0) > edge.revision) continue;
        if (edge.lifecycle === "active") mergedEdges.set(edge.id, edge);
        else mergedEdges.delete(edge.id);
      }
      const next: GraphResult = {
        nodes: [...mergedNodes.values()].sort((a, b) => a.id.localeCompare(b.id)),
        edges: [...mergedEdges.values()].filter(
          (edge) => mergedNodes.has(edge.from) && mergedNodes.has(edge.to),
        ),
        revision: confirmed.revision,
        readContext: confirmed.readContext,
        truncated: false,
      };
      graphRef.current = next;
      loadedRevision.current = confirmed.revision;
      setGraph(next);
      setSelected((old) =>
        old ? (mergedNodes.get(old.id) ?? (nodes.has(old.id) ? null : old)) : null,
      );
      setError("");
      return true;
    },
    [
      projectId,
      queryParams,
      focus,
      onlyMatches,
      search,
      types,
      layers,
      status,
      derivation,
      updateAccessScope,
    ],
  );

  useEffect(() => {
    let live = true;
    let pending = false;
    loadedRevision.current = null;
    const run = (probe = false) => {
      if (probe && (document.hidden || pending)) return;
      pending = true;
      void (async () => {
        const revision = loadedRevision.current;
        if (probe && revision !== null) {
          const current = generation.current;
          const result = await graphGet<GraphResult>(
            `projects/${projectId}/query?since=${String(revision)}&limit=1`,
          );
          if (!live || current !== generation.current || document.hidden) return;
          const accessChanged = updateAccessScope(result.readContext);
          if (!accessChanged && result.revision === revision) {
            setError("");
            return;
          }
          if (!accessChanged && (await refreshDelta(revision))) return;
        }
        await reload();
      })()
        .catch((e: unknown) => {
          if (live) setError(message(e));
        })
        .finally(() => {
          pending = false;
        });
    };
    run();
    const probe = () => {
      run(true);
    };
    const timer = setInterval(probe, 5000);
    document.addEventListener("visibilitychange", probe);
    return () => {
      live = false;
      ++generation.current;
      clearInterval(timer);
      document.removeEventListener("visibilitychange", probe);
    };
  }, [reload, refreshDelta, projectId, updateAccessScope]);

  const shown = useMemo(
    () =>
      graph.nodes.filter(
        (n) =>
          types.has(n.type) &&
          layers.has(n.layer) &&
          (derivation === "all" || n.derivation === derivation),
      ),
    [graph, types, layers, derivation],
  );
  const visibleEdges = useMemo(() => {
    const ids = new Set(shown.map((n) => n.id));
    return graph.edges.filter((e) => ids.has(e.from) && ids.has(e.to));
  }, [shown, graph.edges]);
  const allLayers = useMemo(() => [...new Set(registry.nodeTypes.map((t) => t.layer))], [registry]);
  const matches = useMemo(
    () => (onlyMatches ? new Set<string>() : matchNodes(shown, search)),
    [shown, search, onlyMatches],
  );
  const around = useMemo(
    () => (selected ? neighbours(shown, visibleEdges, selected.id) : []),
    [shown, visibleEdges, selected],
  );

  // Positions survive refreshes and filter changes, so the graph does not jump around.
  const positions = useRef(new Map<string, { x: number; y: number }>());
  const viewport = useRef<{
    zoom: number;
    pan: { x: number; y: number };
    ids: Set<string>;
  } | null>(null);

  useEffect(() => {
    const host = container.current;
    if (!host) return;
    const degree = new Map<string, number>();
    for (const e of visibleEdges) {
      degree.set(e.from, (degree.get(e.from) ?? 0) + 1);
      degree.set(e.to, (degree.get(e.to) ?? 0) + 1);
    }
    const hubDegree = hubThreshold([...degree.values()]);
    const known = positions.current;
    const anchor = centreOf(known);
    // New nodes start beside a neighbour that already has a place (or near the middle), so
    // the layout only settles them instead of rearranging everything.
    const startAt = (id: string): { x: number; y: number } => {
      const own = known.get(id);
      if (own) return own;
      for (const e of visibleEdges) {
        const other = e.from === id ? e.to : e.to === id ? e.from : null;
        const near = other ? known.get(other) : undefined;
        if (near) return jitter(near, 140);
      }
      return jitter(anchor, 260);
    };
    const settled = shown.filter((n) => known.has(n.id)).length;
    const fresh = settled < shown.length * 0.5;
    const instance = cytoscape({
      container: host,
      elements: [
        ...shown.map((n) => ({
          data: {
            id: n.id,
            type: n.type,
            layer: n.layer,
            glyph: glyphOf(n.type),
            image: cardImage(n),
            dot: dotImage(n.type, n.layer),
            short: n.title.length > 34 ? `${n.title.slice(0, 32)}…` : n.title,
            hub: (degree.get(n.id) ?? 0) >= hubDegree ? 1 : 0,
          },
          position: { ...startAt(n.id) },
        })),
        ...visibleEdges.map((e) => ({
          data: {
            id: e.id,
            source: e.from,
            target: e.to,
            label: e.type.replaceAll("_", " "),
            relation: e.type,
            color: edgeColor(e.type),
          },
        })),
      ],
      style: graphStyle(),
      layout: { name: "preset", fit: false },
      minZoom: 0.05,
      maxZoom: 2.5,
    });
    cy.current = instance;
    if (settled < shown.length)
      instance
        .layout({
          // Force-directed, never packed into rows: separate groups and unconnected nodes
          // float around the main graph under gravity instead of being tiled underneath it.
          name: "fcose",
          animate: false,
          randomize: fresh,
          quality: "default",
          packComponents: false,
          // No tiling either: tiles are rows.
          tile: false,
          fit: false,
          nodeDimensionsIncludeLabels: false,
          nodeRepulsion: () => 60000,
          idealEdgeLength: () => 170,
          edgeElasticity: () => 0.4,
          nodeSeparation: 140,
          gravity: 0.5,
          gravityRange: 1.6,
          numIter: 2500,
        } as cytoscape.LayoutOptions)
        .run();
    instance.nodes().forEach((n) => {
      known.set(n.id(), { ...n.position() });
    });

    // Keep the viewport when most of the same nodes are still shown; otherwise show
    // everything (overview first).
    const ids = new Set(shown.map((n) => n.id));
    const before = viewport.current;
    const kept = before ? [...ids].filter((id) => before.ids.has(id)).length : 0;
    if (before && kept >= Math.max(1, ids.size * 0.6)) instance.viewport(before);
    else fitAll(instance);

    // Level of detail: cards below about half size become dots; relation labels appear when
    // zoomed in.
    let dots: boolean | null = null;
    let labels: boolean | null = null;
    const detail = () => {
      const z = instance.zoom();
      viewport.current = { zoom: z, pan: { ...instance.pan() }, ids };
      setZoom(z);
      const nextDots = z < DOT_ZOOM;
      const nextLabels = z >= LABEL_ZOOM;
      if (nextDots === dots && nextLabels === labels) return;
      dots = nextDots;
      labels = nextLabels;
      instance.batch(() => {
        instance.nodes().toggleClass("dot", nextDots);
        instance.edges().toggleClass("far", nextDots);
        instance.edges().toggleClass("labelled", nextLabels);
      });
    };
    detail();
    instance.on("viewport", detail);

    instance.on("tap", "node", (event) => {
      const target: unknown = event.target;
      const id = (target as cytoscape.NodeSingular).id();
      select(shown.find((n) => n.id === id) ?? null);
    });
    instance.on("tap", (event) => {
      // A tap on empty canvas clears the selection.
      if (event.target === instance) select(null);
    });
    // Hover lights up a node's relationships (mouse and pen).
    instance.on("mouseover", "node", (event) => {
      const node = event.target as cytoscape.NodeSingular;
      node.addClass("hover");
      node.connectedEdges().addClass("hover");
      host.style.cursor = "pointer";
    });
    instance.on("mouseout", "node", (event) => {
      const node = event.target as cytoscape.NodeSingular;
      node.removeClass("hover");
      node.connectedEdges().removeClass("hover");
      host.style.cursor = "";
    });

    // Same wheel rule as the whiteboard (shell/CanvasNav.tsx): the mouse wheel and pinch zoom at
    // the pointer, a trackpad swipe pans. Captured on the wrapper so Cytoscape's own wheel
    // handling never runs.
    const wrap = host.parentElement;
    const nav = wheelNavigator(
      (e) => e.target instanceof Node && host.contains(e.target),
      ({ panX, panY, zoom, x, y }) => {
        const box = host.getBoundingClientRect();
        instance.panBy({ x: -panX, y: -panY });
        if (zoom !== 1)
          instance.zoom({
            level: instance.zoom() * zoom,
            renderedPosition: { x: x - box.left, y: y - box.top },
          });
      },
    );
    wrap?.addEventListener("wheel", nav.onWheel, { capture: true, passive: false });

    // Middle (wheel) button drag moves the view, as on the whiteboard. Handled before Cytoscape
    // sees the press; preventing the default stops the browser's auto-scroll mode.
    let panFrom: { x: number; y: number } | null = null;
    const onPress = (e: MouseEvent) => {
      if (e.button !== 1 || !(e.target instanceof Node) || !host.contains(e.target)) return;
      e.preventDefault();
      e.stopPropagation();
      panFrom = { x: e.clientX, y: e.clientY };
      host.style.cursor = "grabbing";
    };
    const onDrag = (e: MouseEvent) => {
      if (!panFrom) return;
      e.preventDefault();
      e.stopPropagation();
      instance.panBy({ x: e.clientX - panFrom.x, y: e.clientY - panFrom.y });
      panFrom = { x: e.clientX, y: e.clientY };
    };
    const onRelease = (e: MouseEvent) => {
      if (!panFrom || e.button !== 1) return;
      e.preventDefault();
      e.stopPropagation();
      panFrom = null;
      host.style.cursor = "";
    };
    // Middle clicks never open links or paste on the canvas.
    const onAux = (e: MouseEvent) => {
      if (e.button === 1 && e.target instanceof Node && host.contains(e.target)) e.preventDefault();
    };
    wrap?.addEventListener("mousedown", onPress, { capture: true });
    window.addEventListener("mousemove", onDrag, { capture: true });
    window.addEventListener("mouseup", onRelease, { capture: true });
    wrap?.addEventListener("auxclick", onAux, { capture: true });
    const observer = new ResizeObserver(() => instance.resize());
    observer.observe(host);
    setEpoch((n) => n + 1);
    return () => {
      wrap?.removeEventListener("wheel", nav.onWheel, { capture: true });
      nav.dispose();
      wrap?.removeEventListener("mousedown", onPress, { capture: true });
      window.removeEventListener("mousemove", onDrag, { capture: true });
      window.removeEventListener("mouseup", onRelease, { capture: true });
      wrap?.removeEventListener("auxclick", onAux, { capture: true });
      observer.disconnect();
      instance.destroy();
      cy.current = null;
    };
  }, [shown, visibleEdges, select]);

  // Cytoscape cannot read CSS variables: restyle and redraw the card images on a theme change.
  // A rebuild (shown changes) already draws with the current theme, so only the theme triggers this.
  const shownRef = useRef(shown);
  shownRef.current = shown;
  useEffect(() => {
    const instance = cy.current;
    if (!instance) return;
    const titles = new Map(shownRef.current.map((n) => [n.id, n]));
    instance.batch(() => {
      instance.style(graphStyle());
      instance.nodes().forEach((n) => {
        const node = titles.get(n.id());
        if (node) n.data({ image: cardImage(node), dot: dotImage(node.type, node.layer) });
      });
      instance.edges().forEach((e) => {
        e.data("color", edgeColor(String(e.data("relation"))));
      });
    });
  }, [theme]);

  const candidateId = candidate === null ? null : (around[candidate]?.id ?? null);

  // Focus and context on the canvas: the selection's neighbourhood, or the search matches.
  useEffect(() => {
    const instance = cy.current;
    if (!instance) return;
    instance.batch(() => {
      instance.elements().removeClass("faded match candidate near");
      instance.nodes(":selected").unselect();
      for (const id of matches) instance.getElementById(id).addClass("match");
      if (selected) {
        const hood = neighbourhood(visibleEdges, selected.id);
        instance.getElementById(selected.id).select();
        instance.nodes().forEach((n) => {
          if (!hood.nodes.has(n.id())) n.addClass("faded");
        });
        instance.edges().forEach((e) => {
          e.addClass(hood.edges.has(e.id()) ? "near" : "faded");
        });
      } else if (search && !onlyMatches) {
        instance.nodes().forEach((n) => {
          if (!matches.has(n.id())) n.addClass("faded");
        });
        instance.edges().forEach((e) => {
          if (!matches.has(e.source().id()) || !matches.has(e.target().id())) e.addClass("faded");
        });
      }
      if (candidateId) instance.getElementById(candidateId).addClass("candidate");
    });
  }, [epoch, selected, matches, search, onlyMatches, visibleEdges, candidateId]);

  // Move the camera smoothly to a node selected from outside the canvas.
  useEffect(() => {
    const instance = cy.current;
    const id = jumpTo.current;
    if (!instance || !id) return;
    const target = instance.getElementById(id);
    if (target.empty()) return;
    jumpTo.current = null;
    instance.animate(
      { center: { eles: target }, zoom: Math.max(instance.zoom(), READABLE_ZOOM) },
      { duration: duration() },
    );
  }, [epoch, selected]);

  // Frame the search matches once typing pauses.
  const matchKey = [...matches].sort().join(",");
  useEffect(() => {
    const instance = cy.current;
    if (!instance || !matchKey || selected) return;
    const timer = setTimeout(() => {
      const eles = instance.nodes().filter((n) => matches.has(n.id()));
      if (eles.empty()) return;
      if (eles.length === 1)
        instance.animate(
          { center: { eles }, zoom: Math.max(instance.zoom(), READABLE_ZOOM) },
          { duration: duration() },
        );
      else instance.animate({ fit: { eles, padding: FIT_PADDING } }, { duration: duration() });
    }, 300);
    return () => {
      clearTimeout(timer);
    };
    // `matches` is represented by `matchKey`.
  }, [matchKey, epoch, selected]);

  const toggle = (setter: React.Dispatch<React.SetStateAction<Set<string>>>, name: string) => {
    setter((old) => {
      const next = new Set(old);
      if (next.has(name)) next.delete(name);
      else next.add(name);
      return next;
    });
  };
  async function expand(node: GraphNode) {
    const access = accessEpoch.current;
    const next = await graphGet<GraphResult>(
      `projects/${projectId}/query?node_id=${node.id}&depth=1&limit=100&incident_edges=true`,
    );
    if (access !== accessEpoch.current || updateAccessScope(next.readContext)) return;
    setGraph((old) => {
      const nodes = [
        ...new Map([...old.nodes, ...next.nodes].map((n) => [n.id, n])).values(),
      ].slice(0, NODE_LIMIT);
      const ids = new Set(nodes.map((n) => n.id));
      const edges = [
        ...new Map([...old.edges, ...next.edges].map((e: GraphEdge) => [e.id, e])).values(),
      ].filter((e) => ids.has(e.from) && ids.has(e.to));
      return {
        ...next,
        nodes,
        edges,
        truncated:
          old.truncated || next.truncated || old.nodes.length + next.nodes.length > NODE_LIMIT,
      };
    });
  }
  const zoomBy = useCallback((factor: number) => {
    const instance = cy.current;
    if (!instance) return;
    instance.animate(
      {
        zoom: {
          level: instance.zoom() * factor,
          renderedPosition: centre(instance),
        },
      },
      { duration: reducedMotion() ? 0 : 150 },
    );
  }, []);
  const fit = useCallback(() => {
    const instance = cy.current;
    if (!instance || instance.elements().empty()) return;
    instance.animate(
      { fit: { eles: instance.elements(), padding: FIT_PADDING } },
      {
        duration: duration(),
        complete: () => {
          if (instance.zoom() > 1) instance.zoom({ level: 1, renderedPosition: centre(instance) });
        },
      },
    );
  }, []);
  const resetZoom = useCallback(() => {
    const instance = cy.current;
    if (!instance) return;
    instance.animate(
      { zoom: { level: 1, renderedPosition: centre(instance) } },
      { duration: reducedMotion() ? 0 : 150 },
    );
  }, []);
  // The shared canvas controls (shell/CanvasNav.tsx) and the command palette use these.
  useCommand("fit", fit);
  useCommand("zoom-in", () => {
    zoomBy(1.25);
  });
  useCommand("zoom-out", () => {
    zoomBy(0.8);
  });
  useCommand("zoom-reset", resetZoom);

  function setFocus(depth: 0 | 1 | 2) {
    if (!selected) return;
    navigate(to(projectId, "graph", { nodeId: selected.id, focus: depth }));
    jumpTo.current = selected.id;
  }
  function resetView() {
    setLayers(new Set(allLayers.filter((layer) => !HIDDEN_BY_DEFAULT.has(layer))));
    setTypes(new Set(registry.nodeTypes.map((t) => t.type)));
    setDerivation("all");
    setSearch("");
    setOnlyMatches(false);
    setStatus("");
    select(null, { keepFocus: false });
    fit();
  }

  const describe = (n: GraphNode) =>
    `${typeName(n.type)}: ${n.title}. ${String(neighbours(shown, visibleEdges, n.id).length)} connections.`;

  /** Keyboard walking (research: single tab stop, arrows cycle neighbours, Enter follows). */
  function onCanvasKey(e: React.KeyboardEvent<HTMLDivElement>) {
    const key = e.key;
    const nav = canvasNavKey(e);
    if (nav === "zoom-in") zoomBy(1.25);
    else if (nav === "zoom-out") zoomBy(0.8);
    else if (nav === "zoom-reset") resetZoom();
    else if (nav === "fit") fit();
    else if (
      !selected &&
      ["ArrowRight", "ArrowLeft", "ArrowUp", "ArrowDown", "Enter"].includes(key)
    ) {
      const instance = cy.current;
      const hub =
        instance && !instance.nodes().empty()
          ? instance
              .nodes()
              .max((n) => n.degree(false))
              .ele.id()
          : null;
      const node = shown.find((n) => n.id === hub);
      if (!node) return;
      select(node, { jump: true });
      setAnnounce(`${describe(node)} Arrow keys choose a connected node, Enter opens it.`);
    } else if (selected && ["ArrowRight", "ArrowDown", "ArrowLeft", "ArrowUp"].includes(key)) {
      if (!around.length) {
        setAnnounce("No connected nodes in this view.");
      } else {
        const step = key === "ArrowRight" || key === "ArrowDown" ? 1 : -1;
        const next = ((candidate ?? (step > 0 ? -1 : 0)) + step + around.length) % around.length;
        setCandidate(next);
        const n = around[next];
        if (n)
          setAnnounce(
            `${String(next + 1)} of ${String(around.length)}: ${n.relation.replaceAll("_", " ")} ${n.outgoing ? "to" : "from"} ${n.title}`,
          );
      }
    } else if (selected && (key === "Enter" || key === " ") && candidateId) {
      const node = shown.find((n) => n.id === candidateId);
      if (!node) return;
      select(node, { jump: true });
      setAnnounce(describe(node));
    } else if (key === "Backspace" && trail.length) {
      const back = shown.find((n) => n.id === trail[trail.length - 1]);
      if (!back) return;
      setTrail((t) => t.slice(0, -1));
      setSelected(back);
      setCandidate(null);
      jumpTo.current = back.id;
      navigate(to(projectId, "graph", { nodeId: back.id, focus }), { replace: true });
      setAnnounce(`Back to ${describe(back)}`);
    } else if (key === "Escape") {
      if (candidate !== null) setCandidate(null);
      else if (selected) {
        select(null, { keepFocus: false });
        setAnnounce("Selection cleared.");
      } else return;
    } else return;
    e.preventDefault();
  }

  const hiddenTypes = registry.nodeTypes.length - types.size;
  // Repository-derived and project_context nodes can never be public (the server refuses too).
  const codeNode =
    selected !== null &&
    (selected.layer === "project_context" || selected.provenance.some((p) => p.kind === "repo"));
  const focusTitle = focus && selected ? selected.title : null;

  return (
    <div className="graph-view">
      <div className="graph-toolbar" role="search" aria-label="Filter the graph">
        <label className="graph-search">
          <Icon name="search" />
          <span className="sr-only">Search</span>
          <input
            type="search"
            value={search}
            onChange={(e) => {
              setSearch(e.target.value);
            }}
            placeholder="Search this graph"
          />
        </label>
        {search && !onlyMatches ? (
          <span className="graph-match-count" aria-live="polite">
            {matches.size === 1 ? "1 match" : `${String(matches.size)} matches`}
          </span>
        ) : null}
        {search || onlyMatches ? (
          <button
            type="button"
            className="app-button"
            aria-pressed={onlyMatches}
            title="Hide everything that does not match (searches the whole project)"
            onClick={() => {
              setOnlyMatches((v) => !v);
            }}
          >
            Only matches
          </button>
        ) : null}
        <button
          type="button"
          className="app-button graph-filters-toggle"
          aria-expanded={filtersOpen}
          aria-controls="graph-filters"
          onClick={() => {
            setFiltersOpen((v) => !v);
          }}
        >
          Filters{hiddenTypes || derivation !== "all" || status ? " •" : ""}
        </button>
        <div className="graph-filters" id="graph-filters" data-open={filtersOpen}>
          <label className="graph-status">
            <span className="sr-only">Status</span>
            <input
              value={status}
              onChange={(e) => {
                setStatus(e.target.value);
              }}
              placeholder="Any status"
            />
          </label>
          <details className="graph-types">
            <summary className="app-button">
              Node types{hiddenTypes ? ` (${String(hiddenTypes)} hidden)` : ""}
              <Icon name="chevron" size={16} />
            </summary>
            <div className="graph-legend">
              {registry.nodeTypes.map((t) => (
                <label className="graph-check" key={t.type}>
                  <input
                    type="checkbox"
                    checked={types.has(t.type)}
                    onChange={() => {
                      toggle(setTypes, t.type);
                    }}
                  />
                  <img
                    className="graph-legend-symbol"
                    src={glyphImage(t.type, t.layer)}
                    alt=""
                    width={14}
                    height={14}
                  />
                  {t.type.replaceAll("_", " ")}
                </label>
              ))}
            </div>
          </details>
          <label className="graph-derivation">
            <span className="sr-only">Derivation</span>
            <select
              className="app-select"
              aria-label="Derivation"
              value={derivation}
              onChange={(e) => {
                setDerivation(e.target.value);
              }}
            >
              <option value="all">All derivations</option>
              {["extracted", "inferred", "ambiguous"].map((v) => (
                <option key={v} value={v}>
                  Derivation: {v}
                </option>
              ))}
            </select>
          </label>
          <span className="app-pill graph-revision">Revision {graph.revision}</span>
          <button type="button" className="app-button" onClick={resetView}>
            Reset view
          </button>
        </div>
        <CanvasNav zoom={zoom} />
      </div>
      {error ? (
        <p role="alert" className="app-error graph-alert">
          {error}
        </p>
      ) : null}
      <div className="graph-stage">
        <div className="graph-canvas-wrap">
          {focusTitle ? (
            <div className="graph-focus-bar" role="status">
              <span>
                Focused on <strong>{focusTitle}</strong>
              </span>
              <span className="graph-segment" role="group" aria-label="Focus depth">
                {([1, 2] as const).map((d) => (
                  <button
                    type="button"
                    key={d}
                    aria-pressed={focus === d}
                    onClick={() => {
                      setFocus(d);
                    }}
                  >
                    {d === 1 ? "1 level" : "2 levels"}
                  </button>
                ))}
              </span>
              <button
                type="button"
                className="graph-focus-exit"
                onClick={() => {
                  setFocus(0);
                }}
              >
                Show whole graph
              </button>
            </div>
          ) : (
            <div className="graph-layer-pills" role="group" aria-label="Layers">
              {allLayers.map((layer) => {
                const tone = layerTone(layer);
                const on = layers.has(layer);
                return (
                  <button
                    type="button"
                    key={layer}
                    className="graph-layer-pill"
                    aria-pressed={on}
                    style={on ? { background: tone.fill, color: tone.text } : undefined}
                    onClick={() => {
                      toggle(setLayers, layer);
                    }}
                  >
                    {layerName(layer)}
                  </button>
                );
              })}
            </div>
          )}
          <div
            ref={container}
            className="graph-canvas"
            tabIndex={0}
            role="application"
            aria-roledescription="graph"
            aria-label={`Knowledge graph, ${String(shown.length)} nodes, ${String(visibleEdges.length)} relationships. Arrow keys choose a connected node, Enter opens it, Backspace goes back, Escape clears.`}
            onKeyDown={onCanvasKey}
          />
          <div className="graph-canvas-bar">
            <span className="graph-canvas-label">
              {shown.length} nodes · {visibleEdges.length} relationships in this view
            </span>
          </div>
          {!shown.length ? (
            <div className="graph-empty">
              <h2>No matching knowledge yet</h2>
              <p>Agents contribute the knowledge. This view updates as it arrives.</p>
            </div>
          ) : null}
          <p className="sr-only" aria-live="polite">
            {announce}
          </p>
        </div>
        <aside
          className="graph-detail"
          aria-label="Node details"
          data-sheet={selected ? sheet : "none"}
        >
          {selected ? (
            <button
              type="button"
              className="graph-sheet-handle"
              aria-label={sheet === "half" ? "Collapse details" : "Expand details"}
              aria-expanded={sheet === "half"}
              onClick={() => {
                setSheet((s) => (s === "half" ? "peek" : "half"));
              }}
            />
          ) : null}
          <p className="app-eyebrow">Node details</p>
          {selected ? (
            <>
              <span
                className="graph-type-pill"
                style={{
                  background: typeTone(selected.type, selected.layer).fill,
                  color: typeTone(selected.type, selected.layer).text,
                }}
              >
                {typeName(selected.type)}
              </span>
              <h2>{selected.title}</h2>
              <p className="graph-detail-meta">
                {selected.status ?? selected.lifecycle} · revision {selected.revision} ·{" "}
                {selected.derivation}
              </p>
              <div className="graph-detail-actions">
                {focus ? null : (
                  <button
                    type="button"
                    className="app-button app-button-s"
                    data-variant="primary"
                    onClick={() => {
                      setFocus(1);
                    }}
                  >
                    Focus on this node
                  </button>
                )}
                <button
                  type="button"
                  className="app-button app-button-s"
                  onClick={() => {
                    void expand(selected).catch((e: unknown) => {
                      setError(message(e));
                    });
                  }}
                >
                  Expand neighbours
                </button>
                <button
                  type="button"
                  className="app-button app-button-s"
                  onClick={() => {
                    select(null, { keepFocus: false });
                  }}
                >
                  Close details
                </button>
              </div>
              {isPublic && role ? (
                <div className="graph-visibility" role="group" aria-label="Visibility">
                  <span className="app-pill" data-tone={selected.public ? "public" : "private"}>
                    {selected.public
                      ? "Public"
                      : codeNode
                        ? "Members only (code is never public)"
                        : "Members only"}
                  </span>
                  {!codeNode && !archived && role !== "viewer" ? (
                    <button
                      type="button"
                      className="app-button app-button-s"
                      aria-pressed={selected.public}
                      aria-disabled={visibilityPending}
                      onClick={() => {
                        setNodePublic(selected, !selected.public);
                      }}
                    >
                      Publish this node
                    </button>
                  ) : null}
                  {visibilityError ? (
                    <p role="alert" className="app-error">
                      {visibilityError}
                    </p>
                  ) : null}
                </div>
              ) : null}
              {selected.body ? <p className="graph-detail-body">{selected.body}</p> : null}
              {around.length ? (
                <>
                  <p className="app-eyebrow">Connected ({around.length})</p>
                  <ul className="graph-neighbours">
                    {around.map((n, i) => (
                      <li key={`${n.id}-${String(i)}`}>
                        <button
                          type="button"
                          data-candidate={i === candidate}
                          onClick={() => {
                            const node = shown.find((s) => s.id === n.id);
                            if (node) select(node, { jump: true });
                          }}
                        >
                          <span className="graph-relation">
                            {n.outgoing ? "→" : "←"} {n.relation.replaceAll("_", " ")}
                          </span>
                          {n.title}
                        </button>
                      </li>
                    ))}
                  </ul>
                </>
              ) : null}
              <p className="app-eyebrow">Provenance</p>
              <ul>
                {selected.provenance.map((p, i) => (
                  <li key={i}>
                    {p.kind === "repo" ? (
                      <>
                        <strong>
                          {p.path}:{p.startLine}–{p.endLine}
                        </strong>
                        <br />
                        {p.repo}
                        <br />
                        <code>{p.commit}</code>
                      </>
                    ) : p.kind === "board_element" ? (
                      `Board ${p.boardId}, element ${p.elementId}, v${String(p.version)}`
                    ) : (
                      p.ref
                    )}
                  </li>
                ))}
              </ul>
              <span className="app-pill" data-tone="green">
                Structurally checked
              </span>
              <p className="app-muted graph-note">Application is not factual verification.</p>
            </>
          ) : (
            <p className="app-muted">
              Select a node to see its details and where it came from. On the graph, Tab to the
              canvas and use the arrow keys.
            </p>
          )}
          <details className="graph-node-list">
            <summary>Browse nodes with the keyboard ({shown.length})</summary>
            {shown.map((n) => (
              <button
                type="button"
                key={n.id}
                onClick={() => {
                  select(n, { jump: true });
                }}
              >
                {n.title}
              </button>
            ))}
          </details>
        </aside>
      </div>
      <p className="app-muted graph-footnote">
        {graph.truncated
          ? `Showing the first ${String(NODE_LIMIT)} matching nodes. Turn off layers or types, or search, to see the rest. `
          : ""}
        Shapes and labels distinguish node types; color is an additional cue. Graph contributions
        are structurally checked, not factually verified.
      </p>
    </div>
  );
}
