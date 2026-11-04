import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import cytoscape, { type Core } from "cytoscape";
import type { GraphNode, GraphEdge, GraphResult } from "@cboard/graph";
import { ApiClient } from "../lib/http.js";
import { Login } from "../ui/Login.js";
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
import "./graph.css";

interface Project {
  id: string;
  title: string;
  visibility: string;
  readContext: boolean;
}
interface Registry {
  nodeTypes: { type: string; layer: string }[];
  relations: { type: string }[];
}
interface View {
  markdown: string;
  truncated: boolean;
  nextCursor?: string;
  revision: number;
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
const message = (e: unknown) => (e instanceof Error ? e.message : "Request failed");
async function get<T>(path: string): Promise<T> {
  const response = await fetch(`/v1/graph/${path}`, { credentials: "same-origin" });
  if (!response.ok)
    throw new Error(
      response.status === 404
        ? "This project or node is unavailable."
        : `Request failed (${String(response.status)})`,
    );
  return response.json() as Promise<T>;
}
function DocumentContent({ markdown, onNode }: { markdown: string; onNode: (id: string) => void }) {
  return (
    <div className="graph-markdown">
      {markdown.split("\n").map((line, i) => {
        const anchor = /^<a id="(node-[\w-]+)"><\/a>$/.exec(line);
        if (anchor) return <span id={anchor[1]} key={i} />;
        const parts = line.split(/(\[[^\]]*\]\(#node-[\w-]+\))/g).map((part, j) => {
          const link = /^\[([^\]]*)\]\(#node-([\w-]+)\)$/.exec(part);
          return link ? (
            <button
              className="graph-node-link"
              key={j}
              onClick={() => {
                if (link[2]) onNode(link[2]);
              }}
            >
              {link[1] || "Open node"}
            </button>
          ) : (
            part
          );
        });
        if (line.startsWith("# ")) return <h2 key={i}>{line.slice(2)}</h2>;
        if (line.startsWith("## ")) return <h3 key={i}>{line.slice(3)}</h3>;
        if (line.startsWith("### ")) return <h4 key={i}>{line.slice(4)}</h4>;
        return line ? <p key={i}>{parts}</p> : null;
      })}
    </div>
  );
}
export function GraphWorkspace() {
  const api = useMemo(() => new ApiClient(), []);
  const [projects, setProjects] = useState<Project[]>([]);
  const [project, setProject] = useState("");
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
  const [tab, setTab] = useState("graph");
  const [view, setView] = useState<View | null>(null);
  const [selected, setSelected] = useState<GraphNode | null>(null);
  const [error, setError] = useState("");
  const [signedIn, setSignedIn] = useState(false);
  const container = useRef<HTMLDivElement>(null);
  const cy = useRef<Core | null>(null);
  const generation = useRef(0);
  const refreshProjects = useCallback(async () => {
    const data = await get<{ projects: Project[] }>("projects");
    setProjects(data.projects);
    setProject((p) => (data.projects.some((v) => v.id === p) ? p : (data.projects[0]?.id ?? "")));
  }, []);
  useEffect(() => {
    void refreshProjects().catch((e: unknown) => {
      setError(message(e));
    });
    void api
      .session()
      .then((s) => {
        setSignedIn(!!s);
      })
      .catch(() => {});
  }, [api, refreshProjects]);
  useEffect(() => {
    setSelected(null);
    setView(null);
    setGraph({ nodes: [], edges: [], revision: 0, truncated: false });
    if (!project) return;
    let live = true;
    void get<{ registry: Registry }>(`projects/${project}`).then(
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
  }, [project]);
  const reload = useCallback(async () => {
    if (!project || !registry.nodeTypes.length) return;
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
        page = await get<GraphResult>(`projects/${project}/query?${params}`);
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
      setSelected((old) => (old ? (next.nodes.find((n) => n.id === old.id) ?? null) : null));
      setError("");
    }
  }, [project, search, status, registry, layers, types, derivation]);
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
    if (tab !== "graph" || !container.current) return;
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
          style: { "border-width": 2.5, "border-color": PALETTE.ink, "border-opacity": 1 },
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
      setSelected(shown.find((n) => n.id === id) ?? null);
    });
    const observer = new ResizeObserver(() => instance.resize());
    observer.observe(container.current);
    return () => {
      observer.disconnect();
      instance.destroy();
      cy.current = null;
    };
  }, [shown, visibleEdges, tab]);
  useEffect(() => {
    setView(null);
    if (!project || tab === "graph") return;
    let live = true;
    void get<View>(`projects/${project}/views/${tab}`).then(
      (v) => {
        if (live) setView(v);
      },
      (e: unknown) => {
        if (live) setError(message(e));
      },
    );
    return () => {
      live = false;
    };
  }, [project, tab, graph.revision]);
  const toggle = (setter: React.Dispatch<React.SetStateAction<Set<string>>>, name: string) => {
    setter((old) => {
      const next = new Set(old);
      if (next.has(name)) next.delete(name);
      else next.add(name);
      return next;
    });
  };
  async function expand(node: GraphNode) {
    const next = await get<GraphResult>(
      `projects/${project}/query?node_id=${node.id}&depth=1&limit=100`,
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
    setSelected(null);
    cy.current?.fit(undefined, 64);
  }
  function download() {
    if (!view) return;
    const url = URL.createObjectURL(
      new Blob([view.markdown], { type: "text/markdown;charset=utf-8" }),
    );
    const a = document.createElement("a");
    a.href = url;
    a.download = `cboard-${tab}.md`;
    a.click();
    URL.revokeObjectURL(url);
  }
  const activeProject = projects.find((p) => p.id === project);
  return (
    <main className="graph-workspace">
      <header className="graph-header">
        <a className="graph-brand" href="/">
          cboard<span>KNOWLEDGE WORKSPACE</span>
        </a>
        <div className="graph-account">
          {signedIn ? (
            <button
              onClick={() => {
                void api.logout().then(() => {
                  setSignedIn(false);
                  void refreshProjects();
                });
              }}
            >
              Sign out
            </button>
          ) : (
            <details>
              <summary>Sign in</summary>
              <Login
                api={api}
                onSession={() => {
                  setSignedIn(true);
                  void refreshProjects();
                }}
              />
            </details>
          )}
          <a href="/legacy">Evidence workspace</a>
        </div>
      </header>
      <div className="graph-shell">
        <aside className="graph-sidebar">
          <p className="graph-eyebrow">PROJECT</p>
          <label className="sr-only" htmlFor="graph-project">
            Project
          </label>
          <select
            id="graph-project"
            value={project}
            onChange={(e) => {
              setProject(e.target.value);
            }}
          >
            <option value="" disabled>
              Select a project
            </option>
            {projects.map((p) => (
              <option key={p.id} value={p.id}>
                {p.title}
              </option>
            ))}
          </select>
          <p className="graph-subtle">
            {activeProject?.visibility ?? "Public projects appear without signing in."}
          </p>
          {activeProject ? (
            <p className="graph-subtle">
              <a href={`/projects/${encodeURIComponent(activeProject.id)}/boards`}>Open boards</a>
            </p>
          ) : null}
          <details open={window.innerWidth > 650}>
            <summary>Types &amp; legend</summary>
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
          <label className="graph-field">
            Derivation
            <select
              aria-label="Derivation"
              value={derivation}
              onChange={(e) => {
                setDerivation(e.target.value);
              }}
            >
              <option value="all">All derivations</option>
              {["extracted", "inferred", "ambiguous"].map((v) => (
                <option key={v}>{v}</option>
              ))}
            </select>
          </label>
          <p className="graph-subtle">
            Graph contributions are structurally checked, not factually verified.
          </p>
        </aside>
        <section className="graph-content">
          <div className="graph-title">
            <div>
              <p className="graph-eyebrow">PROJECT KNOWLEDGE</p>
              <h1>{activeProject?.title ?? "Your shared understanding"}</h1>
              <p className="graph-subtle">
                Explore requirements, decisions, research and code in context.
              </p>
            </div>
            <span className="graph-revision">Revision {graph.revision}</span>
          </div>
          <nav className="graph-tabs" aria-label="Knowledge views">
            {["graph", "prd", "research", "plan", "handoff"].map((v) => (
              <button
                key={v}
                aria-pressed={tab === v}
                onClick={() => {
                  setTab(v);
                }}
              >
                {v === "prd" ? "Requirements" : (v[0]?.toUpperCase() ?? "") + v.slice(1)}
              </button>
            ))}
          </nav>
          {error ? (
            <p role="alert" className="problem">
              {error}
            </p>
          ) : null}
          {tab === "graph" ? (
            <>
              <div className="graph-toolbar">
                <label className="graph-search">
                  <span className="sr-only">Search</span>
                  <svg aria-hidden="true" width="16" height="16" viewBox="0 0 16 16">
                    <circle cx="6.5" cy="6.5" r="5" fill="none" stroke="currentColor" />
                    <path d="M10.5 10.5 15 15" stroke="currentColor" strokeWidth="1.5" />
                  </svg>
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
                <button onClick={resetView}>Reset view</button>
              </div>
              <div className="graph-stage">
                <div className="graph-canvas-wrap">
                  <div className="graph-layer-pills" role="group" aria-label="Layers">
                    {allLayers.map((layer) => {
                      const tone = layerTone(layer);
                      const on = layers.has(layer);
                      return (
                        <button
                          key={layer}
                          className="graph-layer-pill"
                          aria-pressed={on}
                          style={
                            on
                              ? { background: tone.fill, color: tone.text, borderColor: tone.fill }
                              : undefined
                          }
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
                        aria-label="Zoom in"
                        onClick={() => {
                          zoomBy(1.25);
                        }}
                      >
                        +
                      </button>
                      <button
                        aria-label="Zoom out"
                        onClick={() => {
                          zoomBy(0.8);
                        }}
                      >
                        −
                      </button>
                      <button onClick={() => cy.current?.fit(undefined, 64)}>Fit graph</button>
                    </span>
                    <span className="graph-canvas-label">
                      {shown.length} nodes · {visibleEdges.length} relationships in this view
                    </span>
                  </div>
                  {!shown.length ? (
                    <div className="graph-empty">
                      <h2>
                        {project ? "No matching knowledge yet" : "Choose a project to explore"}
                      </h2>
                      <p>Agents contribute the knowledge. This view updates as it arrives.</p>
                    </div>
                  ) : null}
                </div>
                <aside className="graph-detail" aria-label="Node details">
                  <p className="graph-eyebrow">NODE DETAILS</p>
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
                      <p className="graph-eyebrow">PROVENANCE</p>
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
                      <span className="graph-checked-pill">Structurally checked</span>
                      <p className="graph-subtle">Application is not factual verification.</p>
                      <div className="graph-detail-actions">
                        <button
                          onClick={() => {
                            void expand(selected).catch((e: unknown) => {
                              setError(message(e));
                            });
                          }}
                        >
                          Expand neighbours
                        </button>
                        <button
                          onClick={() => {
                            setSelected(null);
                          }}
                        >
                          Close details
                        </button>
                      </div>
                    </>
                  ) : (
                    <p className="graph-subtle">
                      Select a node to see its details and where it came from.
                    </p>
                  )}
                </aside>
              </div>
              {graph.truncated ? (
                <p className="graph-subtle">
                  Showing the first {NODE_LIMIT} matching nodes. Turn off layers or types, or
                  search, to see the rest.
                </p>
              ) : null}
              <p className="graph-subtle">
                Shapes and labels distinguish node types; color is an additional cue.
              </p>
              <details className="graph-node-list">
                <summary>Browse nodes with the keyboard ({shown.length})</summary>
                {shown.map((n) => (
                  <button
                    key={n.id}
                    onClick={() => {
                      setSelected(n);
                    }}
                  >
                    {n.title}
                  </button>
                ))}
              </details>
            </>
          ) : (
            <article className="graph-document">
              <div className="graph-document-actions">
                <h2>{tab === "prd" ? "Requirements" : tab}</h2>
                <button disabled={!view} onClick={download}>
                  Export Markdown
                </button>
              </div>
              {view ? (
                <>
                  <DocumentContent
                    markdown={view.markdown}
                    onNode={(id) => {
                      void get<{ node: GraphNode }>(`projects/${project}/nodes/${id}`)
                        .then((data) => {
                          setSelected(data.node);
                          setTab("graph");
                        })
                        .catch((error: unknown) => {
                          setError(message(error));
                        });
                    }}
                  />
                  {view.nextCursor ? (
                    <button
                      onClick={() => {
                        void get<View>(
                          `projects/${project}/views/${tab}?cursor=${view.nextCursor ?? ""}`,
                        )
                          .then((next) => {
                            setView({ ...next, markdown: view.markdown + "\n" + next.markdown });
                          })
                          .catch((e: unknown) => {
                            setError(message(e));
                          });
                      }}
                    >
                      Load more
                    </button>
                  ) : null}
                </>
              ) : (
                <p>Loading view…</p>
              )}
            </article>
          )}
        </section>
      </div>
    </main>
  );
}
