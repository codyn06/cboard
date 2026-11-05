import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import cytoscape, { type Core } from "cytoscape";
import type { GraphNode, GraphEdge, GraphResult } from "@cboard/graph";
import { Icon } from "../shell/Icon.js";
import { useCommand } from "../shell/commands.js";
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
import { matchNodes, neighbourhood, neighbours } from "./focus.js";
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
const FIT_PADDING = 64;

const reducedMotion = () => window.matchMedia("(prefers-reduced-motion: reduce)").matches;
const duration = () => (reducedMotion() ? 0 : 320);

/**
 * Read-only knowledge graph of one project: filters, the canvas and node details.
 * Research-based controls (cboard graph, question "How should cboard's UI and controls work"):
 * selection fades everything but the neighbourhood, search highlights instead of hiding,
 * the camera moves smoothly, focus mode shows one or two levels around a node, and the canvas
 * can be walked with the keyboard.
 */
export function GraphView(props: { projectId: string; nodeId: string | null; focus: 0 | 1 | 2 }) {
  const { projectId, nodeId, focus } = props;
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
  const container = useRef<HTMLDivElement>(null);
  const cy = useRef<Core | null>(null);
  const generation = useRef(0);
  /** A node to move the camera to once it is on the canvas. */
  const jumpTo = useRef<string | null>(null);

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

  // A node in the address (`?node=`), e.g. from a document link, opens its details.
  useEffect(() => {
    if (!nodeId) {
      setSelected(null);
      return;
    }
    if (selected?.id === nodeId) return;
    let live = true;
    void graphGet<{ node: GraphNode }>(`projects/${projectId}/nodes/${nodeId}`).then(
      (data) => {
        if (!live) return;
        jumpTo.current = data.node.id;
        setSelected(data.node);
      },
      (e: unknown) => {
        if (live) setError(message(e));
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

  const reload = useCallback(async () => {
    if (!registry.nodeTypes.length) return;
    const current = ++generation.current;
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
  }, [projectId, nodeId, focus, onlyMatches, search, status, registry, layers, types, derivation]);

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
  const matches = useMemo(
    () => (onlyMatches ? new Set<string>() : matchNodes(shown, search)),
    [shown, search, onlyMatches],
  );
  const around = useMemo(
    () => (selected ? neighbours(shown, visibleEdges, selected.id) : []),
    [shown, visibleEdges, selected],
  );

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
            "transition-property": "opacity",
            "transition-duration": reducedMotion() ? 0 : 150,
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
        // Focus and context: unrelated elements fade but stay in place.
        { selector: "node.faded", style: { opacity: 0.25 } },
        { selector: "edge.faded", style: { opacity: 0.15 } },
        { selector: "edge.near", style: { width: 2.4 } },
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
      ],
      // Always force-directed (never a grid): connected cards cluster, unrelated ones drift apart.
      layout: {
        name: "cose",
        animate: false,
        // Extra top padding keeps the layer pills clear of the first row of cards.
        padding: FIT_PADDING,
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
    instance.on("tap", (event) => {
      // A tap on empty canvas clears the selection.
      if (event.target === instance) select(null);
    });
    const observer = new ResizeObserver(() => instance.resize());
    observer.observe(container.current);
    setEpoch((n) => n + 1);
    return () => {
      observer.disconnect();
      instance.destroy();
      cy.current = null;
    };
  }, [shown, visibleEdges, select]);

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
    const next = await graphGet<GraphResult>(
      `projects/${projectId}/query?node_id=${node.id}&depth=1&limit=100&incident_edges=true`,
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
  const zoomBy = useCallback((factor: number) => {
    const instance = cy.current;
    if (!instance) return;
    instance.animate(
      {
        zoom: {
          level: instance.zoom() * factor,
          renderedPosition: { x: instance.width() / 2, y: instance.height() / 2 },
        },
      },
      { duration: reducedMotion() ? 0 : 150 },
    );
  }, []);
  const fit = useCallback(() => {
    cy.current?.animate(
      { fit: { eles: cy.current.elements(), padding: FIT_PADDING } },
      {
        duration: duration(),
      },
    );
  }, []);
  useCommand("fit", fit);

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
    if (key === "+" || key === "=") zoomBy(1.25);
    else if (key === "-") zoomBy(0.8);
    else if (key === "0") fit();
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
            <span className="graph-zoom">
              <button
                type="button"
                aria-label="Zoom in"
                title="Zoom in (+)"
                onClick={() => {
                  zoomBy(1.25);
                }}
              >
                +
              </button>
              <button
                type="button"
                aria-label="Zoom out"
                title="Zoom out (−)"
                onClick={() => {
                  zoomBy(0.8);
                }}
              >
                −
              </button>
              <button type="button" title="Fit graph (0)" onClick={fit}>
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
