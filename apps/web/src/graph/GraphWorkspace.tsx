import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import cytoscape, { type Core } from "cytoscape";
import type { GraphNode, GraphEdge, GraphResult } from "@cboard/graph";
import { ApiClient } from "../lib/http.js";
import { Login } from "../ui/Login.js";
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
type NodeShape = cytoscape.Css.NodeShape;
/**
 * Force-directed layout stays readable up to a few hundred nodes; beyond that a network graph
 * needs filtering first. The view fetches at most this many matching nodes, page by page.
 */
const NODE_LIMIT = 500;
/** Code-derived nodes (thousands per repository) start hidden; the layer toggle shows them. */
const HIDDEN_BY_DEFAULT = new Set(["project_context"]);
const shapes: NodeShape[] = [
  "ellipse",
  "rectangle",
  "diamond",
  "hexagon",
  "triangle",
  "round-rectangle",
  "octagon",
  "pentagon",
];
const colors = [
  "#397b73",
  "#477bb1",
  "#9a7142",
  "#925c94",
  "#698b43",
  "#b76c4d",
  "#5969a0",
  "#947a29",
];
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
  const look = useMemo(
    () =>
      new Map(
        registry.nodeTypes.map((t, i) => [
          t.type,
          {
            shape: shapes[i % shapes.length] ?? "ellipse",
            color: colors[Math.floor(i / shapes.length) % colors.length] ?? "#397b73",
          },
        ]),
      ),
    [registry],
  );
  useEffect(() => {
    if (tab !== "graph" || !container.current) return;
    const ids = new Set(shown.map((n) => n.id));
    const instance = cytoscape({
      container: container.current,
      elements: [
        ...shown.map((n) => ({
          data: {
            id: n.id,
            label:
              n.type.slice(0, 3).toUpperCase() +
              " · " +
              (n.title.length > 38 ? n.title.slice(0, 35) + "…" : n.title),
            type: n.type,
            shape: look.get(n.type)?.shape ?? "ellipse",
            color: look.get(n.type)?.color ?? "#397b73",
          },
        })),
        ...graph.edges
          .filter((e) => ids.has(e.from) && ids.has(e.to))
          .map((e) => ({
            data: {
              id: e.id,
              source: e.from,
              target: e.to,
              label: e.type,
              conflict: e.type === "contradicts" ? "yes" : "no",
            },
          })),
      ],
      style: [
        {
          selector: "node",
          style: {
            label: "data(label)",
            shape: "data(shape)" as NodeShape,
            "background-color": "data(color)",
            "font-size": 10,
            color: "#263c3a",
            "text-valign": "bottom",
            "text-margin-y": 8,
            width: 34,
            height: 34,
          },
        },
        {
          selector: "edge",
          style: {
            width: 1.5,
            "line-color": "#c1ccc6",
            "target-arrow-color": "#a8bbb1",
            "target-arrow-shape": "triangle",
            "curve-style": "bezier",
          },
        },
        {
          selector: 'edge[conflict="yes"]',
          style: {
            "line-color": "#bb3e36",
            "target-arrow-color": "#bb3e36",
            width: 3,
            label: "data(label)",
            "font-size": 10,
            "line-style": "dashed",
          },
        },
        { selector: ":selected", style: { "border-width": 3, "border-color": "#172f2d" } },
      ],
      // Always force-directed (never a grid): connected nodes cluster, unrelated ones drift apart.
      layout: {
        name: "cose",
        animate: false,
        padding: 40,
        nodeRepulsion: () => 9000,
        idealEdgeLength: () => 70,
        numIter: shown.length > 200 ? 500 : 1000,
      },
      minZoom: 0.1,
      maxZoom: 3,
    });
    cy.current = instance;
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
  }, [shown, graph.edges, look, tab]);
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
          <details open={window.innerWidth > 650} className="graph-layers">
            <summary>Layers</summary>
            {[...new Set(registry.nodeTypes.map((t) => t.layer))].map((layer) => (
              <label className="graph-check" key={layer}>
                <input
                  type="checkbox"
                  checked={layers.has(layer)}
                  onChange={() => {
                    toggle(setLayers, layer);
                  }}
                />
                {layer.replaceAll("_", " ")}
              </label>
            ))}
          </details>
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
                  <span
                    className="graph-legend-symbol"
                    style={{ color: look.get(t.type)?.color }}
                    aria-hidden="true"
                  >
                    {
                      (
                        {
                          ellipse: "●",
                          rectangle: "■",
                          diamond: "◆",
                          hexagon: "⬢",
                          triangle: "▲",
                          "round-rectangle": "▣",
                          octagon: "⯃",
                          pentagon: "⬟",
                        } as Record<string, string>
                      )[look.get(t.type)?.shape ?? "ellipse"]
                    }
                  </span>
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
                <label>
                  Search
                  <input
                    value={search}
                    onChange={(e) => {
                      setSearch(e.target.value);
                    }}
                    placeholder="Find a decision, task or symbol…"
                  />
                </label>
                <label>
                  Status
                  <input
                    value={status}
                    onChange={(e) => {
                      setStatus(e.target.value);
                    }}
                    placeholder="Any status"
                  />
                </label>
                <button onClick={() => cy.current?.fit(undefined, 40)}>Fit graph</button>
              </div>
              <div className="graph-canvas-wrap">
                <div
                  ref={container}
                  className="graph-canvas"
                  aria-label="Read-only knowledge graph"
                  role="img"
                />
                <span className="graph-canvas-label">
                  {shown.length} nodes · {graph.edges.length} relationships · drag to pan, pinch to
                  zoom
                </span>
                {!shown.length ? (
                  <div className="graph-empty">
                    <h2>{project ? "No matching knowledge yet" : "Choose a project to explore"}</h2>
                    <p>Agents contribute the knowledge. This view updates as it arrives.</p>
                  </div>
                ) : null}
              </div>
              {graph.truncated ? (
                <p className="graph-subtle">
                  Showing the first {NODE_LIMIT} matching nodes. Turn off layers or types, or
                  search, to see the rest.
                </p>
              ) : null}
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
        {selected ? (
          <aside className="graph-detail" aria-label="Node details">
            <button
              className="graph-close"
              onClick={() => {
                setSelected(null);
              }}
            >
              Close details
            </button>
            <p className="graph-eyebrow">{selected.type.replaceAll("_", " ")}</p>
            <h2>{selected.title}</h2>
            <p>
              {selected.status ?? selected.lifecycle} · revision {selected.revision}
            </p>
            <p className="graph-detail-body">{selected.body}</p>
            <h3>Provenance</h3>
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
            <button
              onClick={() => {
                void expand(selected).catch((e: unknown) => {
                  setError(message(e));
                });
              }}
            >
              Expand neighbours
            </button>
            <p className="graph-subtle">
              {selected.derivation} · Structurally checked, not verified
            </p>
          </aside>
        ) : null}
      </div>
    </main>
  );
}
