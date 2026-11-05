import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import cytoscape, { type Core } from "cytoscape";
import type { GraphNode, GraphEdge, GraphResult } from "@cboard/graph";
import { Icon } from "../shell/Icon.js";
import { navigate, to } from "../shell/route.js";
import {
  CARD,
  PALETTE,
  cardImage,
  edgeColor,
  glyphImage,
  glyphOf,
  layerName,
  layerTone,
  typeName,
  typeTone,
} from "./cards.js";
import { graphGet, message } from "./api.js";
import "./graph.css";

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
/** Card titles stay legible down to about this zoom. */
const READABLE_ZOOM = 0.85;
/** Below this fitted zoom the cards are unreadable, so the view starts zoomed in instead. */
const FIT_FLOOR = 0.45;
/** Graphs this small are always shown whole, even on a phone. */
const SMALL_GRAPH = 12;

/** Read-only knowledge graph of one project: filters, the canvas and node details. */
export function GraphView({ projectId, nodeId }: { projectId: string; nodeId: string | null }) {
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
  const [status, setStatus] = useState("");
  const [selected, setSelected] = useState<GraphNode | null>(null);
  const [error, setError] = useState("");
  const container = useRef<HTMLDivElement>(null);
  const cy = useRef<Core | null>(null);
  const generation = useRef(0);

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

  // A node in the address (`?node=`), e.g. from a document view link, opens its details.
  useEffect(() => {
    if (!nodeId) return;
    let live = true;
    void graphGet<{ node: GraphNode }>(`projects/${projectId}/nodes/${nodeId}`).then(
      (data) => {
        if (live) setSelected(data.node);
      },
      (e: unknown) => {
        if (live) setError(message(e));
      },
    );
    return () => {
      live = false;
    };
  }, [projectId, nodeId]);

  const select = useCallback(
    (node: GraphNode | null) => {
      setSelected(node);
      navigate(to(projectId, "graph", { nodeId: node?.id ?? null }), { replace: true });
    },
    [projectId],
  );

  const reload = useCallback(async () => {
    if (!registry.nodeTypes.length) return;
    const current = ++generation.current;
    const allLayers = new Set(registry.nodeTypes.map((t) => t.layer));
    const params = new URLSearchParams({ limit: "300", incident_edges: "true" });
    if (search) params.set("text", search);
    if (status) params.set("statuses", status);
    // Filters run on the server, so the node limit applies to matching nodes only.
    if (layers.size < allLayers.size) params.set("layers", [...layers].join(","));
    if (types.size < registry.nodeTypes.length) params.set("types", [...types].join(","));
    if (derivation !== "all") params.set("derivations", derivation);
    const nodes = new Map<string, GraphNode>();
    const edges = new Map<string, GraphEdge>();
    let page: GraphResult | undefined;
    if (layers.size && types.size) {
      do {
        if (page?.nextCursor) params.set("cursor", page.nextCursor);
        page = await graphGet<GraphResult>(`projects/${projectId}/query?${params}`);
        if (current !== generation.current) return;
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
      setGraph((old) => (JSON.stringify(old) === JSON.stringify(next) ? old : next));
      setSelected((old) => (old ? (next.nodes.find((n) => n.id === old.id) ?? old) : null));
      setError("");
    }
  }, [projectId, search, status, registry, layers, types, derivation]);

  useEffect(() => {
    let live = true;
    const run = () => {
      void reload().catch((e: unknown) => {
        if (live) setError(message(e));
      });
    };
    run();
    const timer = setInterval(run, 5000);
    return () => {
      live = false;
      ++generation.current;
      clearInterval(timer);
    };
  }, [reload]);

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

  useEffect(() => {
    if (!container.current) return;
    const instance = cytoscape({
      container: container.current,
      elements: [
        ...shown.map((n) => ({
          data: {
            id: n.id,
            type: n.type,
            layer: n.layer,
            glyph: glyphOf(n.type),
            image: cardImage(n),
          },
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
      style: [
        {
          // Cards from the board design: the SVG image carries fill, glyph, type and title.
          selector: "node",
          style: {
            shape: "round-rectangle",
            width: CARD.width,
            height: CARD.height,
            // Opaque body so edges pass under the cards, not through them.
            "background-color": "#ffffff",
            "background-opacity": 1,
            "background-image": "data(image)",
            "background-fit": "none",
            "background-width": CARD.width,
            "background-height": CARD.height,
            "background-clip": "none",
            "border-width": 0,
          },
        },
        {
          selector: "edge",
          style: {
            width: 1.4,
            "curve-style": "straight",
            "line-color": "data(color)",
            "target-arrow-color": "data(color)",
            "target-arrow-shape": "triangle",
            "arrow-scale": 0.9,
            label: "data(label)",
            "font-size": 10,
            "font-family": "system-ui, -apple-system, Segoe UI, Roboto, sans-serif",
            color: PALETTE.muted,
            "text-background-color": "#ffffff",
            "text-background-opacity": 1,
            "text-background-padding": "2px",
            // Labels hide when zoomed out too far to read.
            "min-zoomed-font-size": 7,
          },
        },
        {
          selector: 'edge[relation="contradicts"]',
          style: { "line-style": "dashed", width: 2 },
        },
        {
          selector: "node:selected",
          style: { "border-width": 2.5, "border-color": PALETTE.accent, "border-opacity": 1 },
        },
      ],
      // Always force-directed (never a grid): connected cards cluster, unrelated ones drift apart.
      layout: {
        name: "cose",
        animate: false,
        // Extra top padding keeps the layer pills clear of the first row of cards.
        padding: 64,
        nodeDimensionsIncludeLabels: true,
        nodeRepulsion: () => 1200000,
        nodeOverlap: 120,
        idealEdgeLength: () => 230,
        edgeElasticity: () => 80,
        numIter: shown.length > 200 ? 500 : 1000,
      },
      minZoom: 0.08,
      maxZoom: 2.5,
    });
    cy.current = instance;
    // Start readable: show the whole graph when it fits at FIT_FLOOR or more (never above
    // natural card size); otherwise start on the best-connected card at READABLE_ZOOM.
    // "Fit graph" always shows everything.
    if (instance.zoom() > 1) {
      instance.zoom(1);
      instance.center();
    } else if (instance.zoom() < FIT_FLOOR && instance.nodes().length > SMALL_GRAPH) {
      const hub = instance.nodes().max((n) => n.degree(false)).ele;
      instance.zoom(READABLE_ZOOM);
      instance.center(hub);
    }
    instance.on("tap", "node", (event) => {
      const target: unknown = event.target;
      const id = (target as cytoscape.NodeSingular).id();
      select(shown.find((n) => n.id === id) ?? null);
    });
    const observer = new ResizeObserver(() => instance.resize());
    observer.observe(container.current);
    return () => {
      observer.disconnect();
      instance.destroy();
      cy.current = null;
    };
  }, [shown, visibleEdges, select]);

  // Keep the canvas selection in step with the details panel (list, deep link, close).
  useEffect(() => {
    const instance = cy.current;
    if (!instance) return;
    instance.nodes(":selected").unselect();
    if (selected) instance.getElementById(selected.id).select();
  }, [selected, shown]);

  const toggle = (setter: React.Dispatch<React.SetStateAction<Set<string>>>, name: string) => {
    setter((old) => {
      const next = new Set(old);
      if (next.has(name)) next.delete(name);
      else next.add(name);
      return next;
    });
  };
  async function expand(node: GraphNode) {
    const next = await graphGet<GraphResult>(
      `projects/${projectId}/query?node_id=${node.id}&depth=1&limit=100`,
    );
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
  function zoomBy(factor: number) {
    const instance = cy.current;
    if (!instance) return;
    instance.zoom({
      level: instance.zoom() * factor,
      renderedPosition: { x: instance.width() / 2, y: instance.height() / 2 },
    });
  }
  function resetView() {
    setLayers(new Set(allLayers.filter((layer) => !HIDDEN_BY_DEFAULT.has(layer))));
    setTypes(new Set(registry.nodeTypes.map((t) => t.type)));
    setDerivation("all");
    setSearch("");
    setStatus("");
    select(null);
    cy.current?.fit(undefined, 64);
  }
  const hiddenTypes = registry.nodeTypes.length - types.size;

  return (
    <div className="graph-view">
      <div className="graph-toolbar" role="search" aria-label="Filter the graph">
        <label className="graph-search">
          <Icon name="search" />
          <span className="sr-only">Search</span>
          <input
            value={search}
            onChange={(e) => {
              setSearch(e.target.value);
            }}
            placeholder="Search this graph"
          />
        </label>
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
      {error ? (
        <p role="alert" className="app-error graph-alert">
          {error}
        </p>
      ) : null}
      <div className="graph-stage">
        <div className="graph-canvas-wrap">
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
          <div
            ref={container}
            className="graph-canvas"
            aria-label="Read-only knowledge graph"
            role="img"
          />
          <div className="graph-canvas-bar">
            <span className="graph-zoom">
              <button
                type="button"
                aria-label="Zoom in"
                onClick={() => {
                  zoomBy(1.25);
                }}
              >
                +
              </button>
              <button
                type="button"
                aria-label="Zoom out"
                onClick={() => {
                  zoomBy(0.8);
                }}
              >
                −
              </button>
              <button type="button" onClick={() => cy.current?.fit(undefined, 64)}>
                Fit graph
              </button>
            </span>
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
        </div>
        <aside className="graph-detail" aria-label="Node details">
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
              {selected.body ? <p className="graph-detail-body">{selected.body}</p> : null}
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
              <div className="graph-detail-actions">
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
                    select(null);
                  }}
                >
                  Close details
                </button>
              </div>
            </>
          ) : (
            <p className="app-muted">Select a node to see its details and where it came from.</p>
          )}
          <details className="graph-node-list">
            <summary>Browse nodes with the keyboard ({shown.length})</summary>
            {shown.map((n) => (
              <button
                type="button"
                key={n.id}
                onClick={() => {
                  select(n);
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
