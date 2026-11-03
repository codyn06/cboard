// Graph, document views and activity panels. Read-only for everyone: the graph is written by agents over MCP.
import cytoscape from "cytoscape";
import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactElement,
  type ReactNode,
} from "react";
import type {
  ActivityEntry,
  GraphResult,
  NodeDetail,
  Registry,
  ViewName,
  ViewResult,
} from "../../shared/types";
import {
  DERIVATIONS,
  emptyData,
  fetchActivity,
  fetchRegistry,
  formatTime,
  friendlyError,
  getJson,
  isNodeVisible,
  mergeData,
  parseMarkdown,
  type Block,
  type DerivationFilter,
  type Filters,
  type GraphData,
  type Inline,
} from "./api";
import { ShapeIcon } from "./shapes";
import { CSS } from "./styles";

export interface GraphPanelProps {
  projectId: string;
}

const POLL_MS = 5000;
const NOTE = "Graph is written by agents. Structurally checked, not verified.";

// ---- shared hooks / bits ---------------------------------------------------

function useNarrow(ref: React.RefObject<HTMLElement | null>): boolean {
  const [narrow, setNarrow] = useState(false);
  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    const ro = new ResizeObserver(() => {
      setNarrow(el.clientWidth < 700);
    });
    ro.observe(el);
    setNarrow(el.clientWidth < 700);
    return () => {
      ro.disconnect();
    };
  }, [ref]);
  return narrow;
}

/** Load once and poll; keeps the last good value while a refresh fails. */
function usePolled<T>(
  load: () => Promise<T>,
  deps: unknown[],
  ms = POLL_MS,
): { data: T | null; error: string | null; refresh: () => void } {
  const [data, setData] = useState<T | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [tick, setTick] = useState(0);
  const loadRef = useRef(load);
  loadRef.current = load;
  useEffect(() => {
    let alive = true;
    setData(null);
    setError(null);
    const run = (): void => {
      loadRef.current().then(
        (d) => {
          if (!alive) return;
          setData(d);
          setError(null);
        },
        (e: unknown) => {
          if (alive) setError(friendlyError(e));
        },
      );
    };
    run();
    const id = setInterval(() => {
      if (!document.hidden) run();
    }, ms);
    return () => {
      alive = false;
      clearInterval(id);
    };
  }, [...deps, tick, ms]);
  return {
    data,
    error,
    refresh: () => {
      setTick((t) => t + 1);
    },
  };
}

function InlineView({
  inl,
  onNode,
}: {
  inl: Inline[];
  onNode?: ((id: string) => void) | undefined;
}): ReactElement {
  return (
    <>
      {inl.map((x, i) => {
        if (x.t === "bold") return <strong key={i}>{x.v}</strong>;
        if (x.t === "code") return <code key={i}>{x.v}</code>;
        if (x.t === "link") {
          if (x.href.startsWith("#node:")) {
            const id = x.href.slice(6);
            return (
              <button key={i} type="button" className="gp-link" onClick={() => onNode?.(id)}>
                {x.v}
              </button>
            );
          }
          return (
            <a key={i} href={x.href} target="_blank" rel="noopener noreferrer">
              {x.v}
            </a>
          );
        }
        return <span key={i}>{x.v}</span>;
      })}
    </>
  );
}

function Markdown({
  text,
  onNode,
}: {
  text: string;
  onNode?: ((id: string) => void) | undefined;
}): ReactElement {
  const blocks: Block[] = useMemo(() => parseMarkdown(text), [text]);
  return (
    <div className="gp-md">
      {blocks.map((b, i) => {
        if (b.t === "p")
          return (
            <p key={i}>
              <InlineView inl={b.inl} onNode={onNode} />
            </p>
          );
        if (b.t === "h")
          return (
            <h6 key={i}>
              <InlineView inl={b.inl} onNode={onNode} />
            </h6>
          );
        const items = b.items.map((it, j) => (
          <li key={j}>
            <InlineView inl={it} onNode={onNode} />
          </li>
        ));
        return b.t === "ul" ? <ul key={i}>{items}</ul> : <ol key={i}>{items}</ol>;
      })}
    </div>
  );
}

function Shell({
  children,
  className = "",
}: {
  children: ReactNode;
  className?: string;
}): ReactElement {
  return (
    <div className={`gp ${className}`}>
      <style>{CSS}</style>
      {children}
    </div>
  );
}

// ---- GraphPanel ------------------------------------------------------------

function cyStyle(registry: Registry): cytoscape.StylesheetJson {
  const style: cytoscape.StylesheetJson = [
    {
      selector: "node",
      style: {
        label: "data(label)",
        width: 38,
        height: 38,
        "font-size": 10,
        color: "#222",
        "text-valign": "bottom",
        "text-margin-y": 3,
        "text-wrap": "ellipsis",
        "text-max-width": "90px",
        "text-background-color": "#fff",
        "text-background-opacity": 0.75,
        "text-background-padding": "1px",
        "border-width": 1.5,
        "border-color": "#333",
        "background-color": "#999",
        shape: "ellipse",
      },
    },
    {
      selector: "node[derivation = 'inferred']",
      style: { "border-style": "dotted", "border-width": 3 },
    },
    {
      selector: "node[derivation = 'ambiguous']",
      style: { "border-style": "dashed", "border-width": 3 },
    },
    {
      selector: "node:selected",
      style: { "border-width": 4, "border-color": "#ff00aa", "border-style": "solid" },
    },
    {
      selector: "edge",
      style: {
        width: 1.5,
        "line-color": "#9aa0aa",
        "target-arrow-color": "#9aa0aa",
        "target-arrow-shape": "triangle",
        "curve-style": "bezier",
        label: "data(label)",
        "font-size": 8,
        color: "#666",
        "text-rotation": "autorotate",
        "text-background-color": "#fff",
        "text-background-opacity": 0.8,
        "text-background-padding": "1px",
      },
    },
    {
      selector: "edge[type = 'contradicts']",
      style: {
        width: 3.5,
        "line-color": "#d32f2f",
        "target-arrow-color": "#d32f2f",
        "source-arrow-color": "#d32f2f",
        "source-arrow-shape": "triangle",
        "line-style": "dashed",
        color: "#b71c1c",
        "font-size": 10,
        "font-weight": "bold",
      },
    },
    { selector: ".hidden", style: { display: "none" } },
  ];
  for (const t of registry.nodeTypes) {
    style.push({
      selector: `node[type = '${t.type}']`,
      style: { shape: t.shape as cytoscape.Css.NodeShape, "background-color": t.color },
    });
  }
  return style;
}

function GraphPanelInner({
  projectId,
  registry,
}: GraphPanelProps & { registry: Registry }): ReactElement {
  const rootRef = useRef<HTMLDivElement>(null);
  const cyBox = useRef<HTMLDivElement>(null);
  const cyRef = useRef<cytoscape.Core | null>(null);
  const narrow = useNarrow(rootRef);

  const [text, setText] = useState("");
  const [query, setQuery] = useState("");
  const [data, setData] = useState<GraphData>(emptyData);
  const [truncated, setTruncated] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [loaded, setLoaded] = useState(false);
  const [layoutKind, setLayoutKind] = useState<"cose" | "breadthfirst">("cose");
  const [filters, setFilters] = useState<Filters>(() => ({
    hiddenLayers: new Set<string>(),
    hiddenTypes: new Set<string>(),
    derivations: new Set<DerivationFilter>(DERIVATIONS),
  }));
  const [panelOpen, setPanelOpen] = useState(false);
  const [selected, setSelected] = useState<string | null>(null);
  const [detail, setDetail] = useState<NodeDetail | null>(null);
  const [detailError, setDetailError] = useState<string | null>(null);
  const [tick, setTick] = useState(0);

  // debounce search
  useEffect(() => {
    const id = setTimeout(() => {
      setQuery(text.trim());
    }, 300);
    return () => {
      clearTimeout(id);
    };
  }, [text]);

  // reset when project or search changes
  useEffect(() => {
    setData(emptyData());
    setLoaded(false);
    setSelected(null);
  }, [projectId, query]);

  // fetch + poll (merge; existing nodes keep their positions)
  useEffect(() => {
    let alive = true;
    const run = (): void => {
      const qs = new URLSearchParams();
      if (query) qs.set("text", query);
      qs.set("limit", "300");
      getJson<GraphResult>(
        `/api/projects/${encodeURIComponent(projectId)}/graph?${qs.toString()}`,
      ).then(
        (r) => {
          if (!alive) return;
          setData((d) => mergeData(d, r.nodes, r.edges));
          setTruncated(r.truncated);
          setError(null);
          setLoaded(true);
        },
        (e: unknown) => {
          if (alive) setError(friendlyError(e));
        },
      );
    };
    run();
    const id = setInterval(() => {
      if (!document.hidden) run();
    }, POLL_MS);
    return () => {
      alive = false;
      clearInterval(id);
    };
  }, [projectId, query, tick]);

  // create cytoscape once
  useEffect(() => {
    if (!cyBox.current) return;
    const cy = cytoscape({
      container: cyBox.current,
      elements: [],
      style: cyStyle(registry),
      minZoom: 0.1,
      maxZoom: 3,
      wheelSensitivity: 0.3,
    });
    cy.on("tap", "node", (ev) => {
      setSelected((ev.target as cytoscape.NodeSingular).id());
    });
    cy.on("tap", (ev) => {
      if (ev.target === cy) setSelected(null);
    });
    cyRef.current = cy;
    // Keep the canvas in sync with its box; refit until the user pans or zooms.
    let userMoved = false;
    let programmatic = false;
    const clamp = (): void => {
      programmatic = true;
      if (cy.zoom() > 1.2) {
        cy.zoom(1.2);
        cy.center();
      }
      programmatic = false;
    };
    cy.on("layoutstop", clamp);
    cy.on("dragpan zoom", () => {
      if (!programmatic) userMoved = true;
    });
    const ro = new ResizeObserver(() => {
      cy.resize();
      if (!userMoved && cy.nodes().nonempty()) {
        programmatic = true;
        cy.fit(undefined, 30);
        programmatic = false;
        clamp();
      }
    });
    ro.observe(cyBox.current);
    return () => {
      ro.disconnect();
      cy.destroy();
      cyRef.current = null;
    };
  }, [registry]);

  const typeInfo = useMemo(
    () => new Map(registry.nodeTypes.map((t) => [t.type, t] as const)),
    [registry],
  );

  // sync data into cytoscape
  const laidOut = useRef(false);
  useEffect(() => {
    laidOut.current = false;
  }, [projectId, query]);
  useEffect(() => {
    const cy = cyRef.current;
    if (!cy) return;
    const nodes = Object.values(data.nodes);
    const edges = Object.values(data.edges);
    const fresh: cytoscape.NodeSingular[] = [];
    cy.batch(() => {
      cy.nodes()
        .filter((el) => !(el.id() in data.nodes))
        .remove();
      for (const n of nodes) {
        const el = cy.getElementById(n.id);
        const d = {
          id: n.id,
          label: n.title,
          type: n.type,
          derivation: n.derivation ?? "unspecified",
        };
        if (el.empty()) {
          const added = cy.add({ group: "nodes", data: d });
          fresh.push(added);
        } else {
          el.data(d);
        }
      }
      for (const e of edges) {
        const el = cy.getElementById(e.id);
        const d = {
          id: e.id,
          source: e.from,
          target: e.to,
          type: e.type,
          label: e.type.replace(/_/g, " "),
        };
        if (
          el.empty() &&
          cy.getElementById(e.from).nonempty() &&
          cy.getElementById(e.to).nonempty()
        ) {
          cy.add({ group: "edges", data: d });
        }
      }
    });
    if (fresh.length === 0) return;
    if (!laidOut.current) {
      laidOut.current = true;
      cy.layout(layoutOptions(layoutKind, true)).run();
      return;
    }
    // Later arrivals: place near a neighbour, keep everything else where it is.
    for (const node of fresh) {
      const nb = node.neighborhood("node").filter((x) => !fresh.some((f) => f.id() === x.id()));
      const ext = cy.extent();
      const anchor = nb.nodes()[0];
      const base = anchor ? anchor.position() : { x: ext.x1 + ext.w / 2, y: ext.y1 + ext.h / 2 };
      node.position({
        x: base.x + (Math.random() - 0.5) * 140,
        y: base.y + (Math.random() - 0.5) * 140,
      });
    }
  }, [data]);

  // re-run layout when kind changes
  useEffect(() => {
    const cy = cyRef.current;
    if (cy && laidOut.current)
      cy.elements(":visible").layout(layoutOptions(layoutKind, false)).run();
  }, [layoutKind]);

  // filters -> hidden class
  useEffect(() => {
    const cy = cyRef.current;
    if (!cy) return;
    cy.batch(() => {
      for (const n of Object.values(data.nodes)) {
        cy.getElementById(n.id).toggleClass("hidden", !isNodeVisible(n, filters));
      }
    });
  }, [filters, data]);

  // selection highlight
  useEffect(() => {
    const cy = cyRef.current;
    if (!cy) return;
    cy.elements().unselect();
    if (selected) cy.getElementById(selected).select();
  }, [selected, data]);

  // node detail
  const selectedRev = selected ? data.nodes[selected]?.revision : undefined;
  useEffect(() => {
    if (!selected) {
      setDetail(null);
      setDetailError(null);
      return;
    }
    let alive = true;
    getJson<NodeDetail>(`/api/graph/nodes/${encodeURIComponent(selected)}`).then(
      (d) => {
        if (alive) {
          setDetail(d);
          setDetailError(null);
        }
      },
      (e: unknown) => {
        if (alive) setDetailError(friendlyError(e));
      },
    );
    return () => {
      alive = false;
    };
  }, [selected, selectedRev, tick]);

  const expand = useCallback(
    (id: string) => {
      const qs = new URLSearchParams({ nodeId: id, depth: "1", limit: "300" });
      getJson<GraphResult>(
        `/api/projects/${encodeURIComponent(projectId)}/graph?${qs.toString()}`,
      ).then(
        (r) => {
          setData((d) => mergeData(d, r.nodes, r.edges));
        },
        (e: unknown) => {
          setDetailError(friendlyError(e));
        },
      );
    },
    [projectId],
  );

  const navigate = useCallback(
    (id: string) => {
      if (!data.nodes[id]) expand(id);
      setSelected(id);
      const cy = cyRef.current;
      const el = cy?.getElementById(id);
      if (cy && el?.nonempty()) cy.animate({ center: { eles: el } }, { duration: 250 });
    },
    [data, expand],
  );

  const toggle = (key: "hiddenLayers" | "hiddenTypes", value: string): void => {
    setFilters((f) => {
      const next = new Set(f[key]);
      if (next.has(value)) next.delete(value);
      else next.add(value);
      return { ...f, [key]: next };
    });
  };
  const toggleDerivation = (d: DerivationFilter): void => {
    setFilters((f) => {
      const next = new Set(f.derivations);
      if (next.has(d)) next.delete(d);
      else next.add(d);
      return { ...f, derivations: next };
    });
  };

  const counts = useMemo(() => {
    const c = new Map<string, number>();
    for (const n of Object.values(data.nodes)) c.set(n.type, (c.get(n.type) ?? 0) + 1);
    return c;
  }, [data]);
  const total = Object.keys(data.nodes).length;

  const sidebar = (
    <aside className={`gp-side${narrow ? " overlay" : ""}`} aria-label="Graph filters and legend">
      {narrow && (
        <button
          type="button"
          className="x"
          onClick={() => {
            setPanelOpen(false);
          }}
        >
          Close
        </button>
      )}
      <h4>Layout</h4>
      <select
        aria-label="Layout"
        value={layoutKind}
        onChange={(e) => {
          setLayoutKind(e.target.value as "cose" | "breadthfirst");
        }}
      >
        <option value="cose">Force (cose)</option>
        <option value="breadthfirst">Tree (breadthfirst)</option>
      </select>
      <h4>Derivation</h4>
      {DERIVATIONS.map((d) => (
        <label key={d}>
          <input
            type="checkbox"
            checked={filters.derivations.has(d)}
            onChange={() => {
              toggleDerivation(d);
            }}
          />{" "}
          {d}
        </label>
      ))}
      <h4>Layers and types (shape and colour)</h4>
      {registry.layers.map((l) => (
        <div key={l.layer}>
          <label className="layer">
            <input
              type="checkbox"
              checked={!filters.hiddenLayers.has(l.layer)}
              onChange={() => {
                toggle("hiddenLayers", l.layer);
              }}
            />
            {l.label}
          </label>
          {l.nodeTypes.map((t) => (
            <label key={t.type} className="typ">
              <input
                type="checkbox"
                checked={!filters.hiddenTypes.has(t.type)}
                onChange={() => {
                  toggle("hiddenTypes", t.type);
                }}
              />
              <ShapeIcon shape={t.shape} color={t.color} />
              {t.label} ({counts.get(t.type) ?? 0})
            </label>
          ))}
        </div>
      ))}
      <h4>Edges</h4>
      <div className="gp-legend">
        <span>
          <svg width="28" height="10" aria-hidden="true">
            <line x1="0" y1="5" x2="22" y2="5" stroke="#9aa0aa" strokeWidth="1.5" />
            <polygon points="22,1 28,5 22,9" fill="#9aa0aa" />
          </svg>{" "}
          relation (grey, labelled)
        </span>
        <span>
          <svg width="28" height="10" aria-hidden="true">
            <line
              x1="0"
              y1="5"
              x2="22"
              y2="5"
              stroke="#d32f2f"
              strokeWidth="3.5"
              strokeDasharray="4 3"
            />
            <polygon points="22,1 28,5 22,9" fill="#d32f2f" />
          </svg>{" "}
          contradicts (red, dashed)
        </span>
        <span>Border: dotted = inferred, dashed = ambiguous</span>
      </div>
    </aside>
  );

  return (
    <div ref={rootRef} className="gp">
      <style>{CSS}</style>
      <div className="gp-note">{NOTE}</div>
      <div className="gp-bar">
        {narrow && (
          <button
            type="button"
            aria-expanded={panelOpen}
            onClick={() => {
              setPanelOpen((o) => !o);
            }}
          >
            Filters and legend
          </button>
        )}
        <input
          type="search"
          aria-label="Search graph"
          placeholder="Search nodes"
          value={text}
          onChange={(e) => {
            setText(e.target.value);
          }}
        />
        <button
          type="button"
          onClick={() => {
            setTick((t) => t + 1);
          }}
        >
          Refresh
        </button>
        <button
          type="button"
          onClick={() => {
            cyRef.current?.fit(undefined, 30);
          }}
        >
          Fit
        </button>
        <span className="gp-row">{total} nodes</span>
      </div>
      <div className="gp-body">
        {(!narrow || panelOpen) && sidebar}
        <div className="gp-canvas">
          <div ref={cyBox} className="gp-cy" role="img" aria-label="Knowledge graph" />
          {error && (
            <div className="gp-empty gp-err" role="alert">
              {error}
            </div>
          )}
          {!error && loaded && total === 0 && (
            <div className="gp-empty">
              {query ? "No nodes match this search." : "No graph yet. Agents add nodes over MCP."}
            </div>
          )}
          {!error && !loaded && <div className="gp-empty">Loading graph...</div>}
          {truncated && (
            <div className="gp-badge">
              Truncated to 300 nodes. Narrow the search to see the rest.
            </div>
          )}
        </div>
        {selected && (
          <aside className={`gp-drawer${narrow ? " sheet" : ""}`} aria-label="Node details">
            <button
              type="button"
              className="x"
              onClick={() => {
                setSelected(null);
              }}
            >
              Close
            </button>
            {detailError && <p className="gp-err">{detailError}</p>}
            {detail && detail.node.id === selected && (
              <NodeDrawer
                detail={detail}
                typeLabel={typeInfo.get(detail.node.type)?.label ?? detail.node.type}
                onNavigate={navigate}
                onExpand={expand}
              />
            )}
            {!detail && !detailError && <p className="gp-msg">Loading...</p>}
          </aside>
        )}
      </div>
    </div>
  );
}

function layoutOptions(kind: "cose" | "breadthfirst", randomize: boolean): cytoscape.LayoutOptions {
  if (kind === "breadthfirst")
    return { name: "breadthfirst", animate: false, fit: true, padding: 30, spacingFactor: 1.1 };
  return {
    name: "cose",
    animate: false,
    randomize,
    fit: true,
    padding: 30,
    nodeRepulsion: () => 12000,
    idealEdgeLength: () => 90,
  };
}

function NodeDrawer({
  detail,
  typeLabel,
  onNavigate,
  onExpand,
}: {
  detail: NodeDetail;
  typeLabel: string;
  onNavigate: (id: string) => void;
  onExpand: (id: string) => void;
}): ReactElement {
  const { node, edges } = detail;
  return (
    <div>
      <h3>{node.title}</h3>
      <dl>
        <dt>Type</dt>
        <dd>{typeLabel}</dd>
        <dt>Layer</dt>
        <dd>{node.layer.replace(/_/g, " ")}</dd>
        <dt>Status</dt>
        <dd>{node.status ? <span className="gp-chip status">{node.status}</span> : "none"}</dd>
        <dt>Derivation</dt>
        <dd>{node.derivation ?? "unspecified"}</dd>
        <dt>Created by</dt>
        <dd>
          {node.createdBy.label} (for {node.createdBy.userId})
        </dd>
        <dt>Revision</dt>
        <dd>{node.revision}</dd>
        <dt>Updated</dt>
        <dd>{formatTime(node.updatedAt)}</dd>
        <dt>Id</dt>
        <dd>
          <code>{node.id}</code>
        </dd>
        {node.aliases.length > 0 && (
          <>
            <dt>Aliases</dt>
            <dd>{node.aliases.join(", ")}</dd>
          </>
        )}
      </dl>
      {node.body.trim() && (
        <>
          <h5>Body</h5>
          <Markdown text={node.body} onNode={onNavigate} />
        </>
      )}
      <h5>Provenance</h5>
      {node.provenance.length === 0 ? (
        <p className="gp-row">None recorded.</p>
      ) : (
        <ul>
          {node.provenance.map((p, i) => (
            <li key={i}>
              {p.kind}:{" "}
              {/^https?:\/\//i.test(p.ref) ? (
                <a href={p.ref} target="_blank" rel="noopener noreferrer">
                  {p.ref}
                </a>
              ) : (
                p.ref
              )}
              {p.detail ? ` (${p.detail})` : ""}
            </li>
          ))}
        </ul>
      )}
      <h5>Connections ({edges.length})</h5>
      {edges.length === 0 ? (
        <p className="gp-row">No edges.</p>
      ) : (
        <ul>
          {edges.map((e) => (
            <li key={e.id}>
              {e.direction === "out"
                ? `${e.type.replace(/_/g, " ")} → `
                : `← ${e.type.replace(/_/g, " ")} `}
              <button
                type="button"
                className="gp-link"
                onClick={() => {
                  onNavigate(e.otherId);
                }}
              >
                {e.otherTitle}
              </button>
            </li>
          ))}
        </ul>
      )}
      <button
        type="button"
        onClick={() => {
          onExpand(node.id);
        }}
      >
        Expand neighbours
      </button>
    </div>
  );
}

export function GraphPanel({ projectId }: GraphPanelProps): ReactElement {
  const reg = usePolled(fetchRegistry, [], 60000);
  if (!reg.data) {
    return (
      <Shell>
        <div
          className={`gp-msg${reg.error ? " gp-err" : ""}`}
          role={reg.error ? "alert" : undefined}
        >
          {reg.error ?? "Loading graph..."}
        </div>
      </Shell>
    );
  }
  return <GraphPanelInner key={projectId} projectId={projectId} registry={reg.data} />;
}

// ---- DocsPanel -------------------------------------------------------------

const VIEWS: { id: ViewName; label: string }[] = [
  { id: "prd", label: "Requirements (PRD)" },
  { id: "research", label: "Research summary" },
  { id: "plan", label: "Plan" },
  { id: "handoff", label: "Handoff" },
];

export function DocsPanel({ projectId }: GraphPanelProps): ReactElement {
  const [view, setView] = useState<ViewName>("prd");
  const [open, setOpen] = useState<Set<string>>(new Set());
  const [copied, setCopied] = useState<string | null>(null);
  const { data, error } = usePolled(
    () => getJson<ViewResult>(`/api/projects/${encodeURIComponent(projectId)}/views/${view}`),
    [projectId, view],
  );
  const toggleOpen = (id: string): void => {
    setOpen((o) => {
      const n = new Set(o);
      if (n.has(id)) n.delete(id);
      else n.add(id);
      return n;
    });
  };
  const copy = (id: string): void => {
    void navigator.clipboard.writeText(id).then(
      () => {
        setCopied(id);
        setTimeout(() => {
          setCopied(null);
        }, 1500);
      },
      () => {
        /* clipboard unavailable */
      },
    );
  };
  const exportMd = (): void => {
    if (!data) return;
    const url = URL.createObjectURL(
      new Blob([data.markdown], { type: "text/markdown;charset=utf-8" }),
    );
    const a = document.createElement("a");
    a.href = url;
    a.download = `${view}.md`;
    document.body.appendChild(a);
    a.click();
    a.remove();
    setTimeout(() => {
      URL.revokeObjectURL(url);
    }, 1000);
  };
  const jump = (id: string): void => {
    setOpen((o) => new Set(o).add(id));
    document.getElementById(`gp-doc-${id}`)?.scrollIntoView({ block: "center" });
  };

  return (
    <Shell>
      <div className="gp-note">
        Structurally checked, not verified. Generated from the graph; read-only.
      </div>
      <div className="gp-bar">
        <div className="gp-tabs" role="group" aria-label="Document view">
          {VIEWS.map((v) => (
            <button
              key={v.id}
              type="button"
              aria-pressed={view === v.id}
              onClick={() => {
                setView(v.id);
              }}
            >
              {v.label}
            </button>
          ))}
        </div>
        <a
          href={`/api/projects/${encodeURIComponent(projectId)}/views/${view}?format=md`}
          download={`${view}.md`}
          onClick={(e) => {
            e.preventDefault();
            exportMd();
          }}
        >
          <button type="button" disabled={!data}>
            Export Markdown
          </button>
        </a>
      </div>
      <div className="gp-scroll">
        {error && (
          <p className="gp-msg gp-err" role="alert">
            {error}
          </p>
        )}
        {!data && !error && <p className="gp-msg">Loading...</p>}
        {data && (
          <>
            <h2 style={{ fontSize: 17, overflowWrap: "anywhere" }}>{data.title}</h2>
            {data.sections.map((s) => (
              <section key={s.heading}>
                <h3 style={{ fontSize: 15 }}>{s.heading}</h3>
                {s.nodes.length === 0 && <p className="gp-row">None yet.</p>}
                {s.nodes.map((n) => (
                  <article key={n.id} id={`gp-doc-${n.id}`} className="gp-card">
                    <h4>
                      {n.title} {n.status && <span className="gp-chip status">{n.status}</span>}
                    </h4>
                    <div className="gp-row">
                      <code>{n.id}</code>
                      <button
                        type="button"
                        className="gp-link"
                        onClick={() => {
                          copy(n.id);
                        }}
                      >
                        {copied === n.id ? "Copied" : "Copy id"}
                      </button>
                      {n.body.trim() && (
                        <button
                          type="button"
                          className="gp-link"
                          aria-expanded={open.has(n.id)}
                          onClick={() => {
                            toggleOpen(n.id);
                          }}
                        >
                          {open.has(n.id) ? "Hide details" : "Show details"}
                        </button>
                      )}
                      <span>by {n.createdBy.label}</span>
                    </div>
                    {open.has(n.id) && <Markdown text={n.body} onNode={jump} />}
                    {n.related && n.related.length > 0 && (
                      <ul>
                        {n.related.map((r, i) => (
                          <li key={i}>
                            {r.direction === "out"
                              ? r.relation.replace(/_/g, " ")
                              : `${r.relation.replace(/_/g, " ")} (incoming)`}
                            :{" "}
                            <button
                              type="button"
                              className="gp-link"
                              onClick={() => {
                                jump(r.nodeId);
                              }}
                            >
                              {r.title}
                            </button>{" "}
                            <code>{r.nodeId}</code>
                          </li>
                        ))}
                      </ul>
                    )}
                  </article>
                ))}
              </section>
            ))}
          </>
        )}
      </div>
    </Shell>
  );
}

// ---- ActivityPanel ---------------------------------------------------------

export function ActivityPanel({ projectId }: GraphPanelProps): ReactElement {
  const { data, error } = usePolled<ActivityEntry[]>(() => fetchActivity(projectId), [projectId]);
  const [open, setOpen] = useState<Set<string>>(new Set());
  return (
    <Shell>
      <div className="gp-note">{NOTE} Contributions apply automatically unless they conflict.</div>
      <div className="gp-scroll">
        {error && (
          <p className="gp-msg gp-err" role="alert">
            {error}
          </p>
        )}
        {!data && !error && <p className="gp-msg">Loading...</p>}
        {data?.length === 0 && <p className="gp-msg">No contributions yet.</p>}
        {data?.map((a) => {
          const isOpen = open.has(a.contributionId);
          return (
            <article key={a.contributionId} className="gp-card">
              <div className="gp-row">
                <span className={`gp-chip ${a.status}`}>
                  {a.status === "applied" ? "Applied" : "Returned to agent"}
                </span>
                <time dateTime={a.at}>{formatTime(a.at)}</time>
                <span>
                  {a.agentLabel} for {a.userName}
                </span>
              </div>
              <h4 style={{ marginTop: 6 }}>{a.summary || "(no summary)"}</h4>
              <div className="gp-row">
                <span>{a.counts.nodes} nodes</span>
                <span>{a.counts.edges} edges</span>
                <span>{a.counts.revisions} revisions</span>
                {a.conflicts.length > 0 && (
                  <button
                    type="button"
                    className="gp-link"
                    aria-expanded={isOpen}
                    onClick={() => {
                      setOpen((o) => {
                        const n = new Set(o);
                        if (n.has(a.contributionId)) n.delete(a.contributionId);
                        else n.add(a.contributionId);
                        return n;
                      });
                    }}
                  >
                    {isOpen ? "Hide" : "Show"} {a.conflicts.length} conflict
                    {a.conflicts.length === 1 ? "" : "s"}
                  </button>
                )}
              </div>
              {isOpen && (
                <ul>
                  {a.conflicts.map((c, i) => (
                    <li key={i}>
                      <strong>{c.code}</strong> at <code>{c.path || "(contribution)"}</code>:{" "}
                      {c.message}
                      {c.existing && (
                        <>
                          {" "}
                          Existing: {c.existing.title} (<code>{c.existing.id}</code>)
                        </>
                      )}
                    </li>
                  ))}
                </ul>
              )}
            </article>
          );
        })}
      </div>
    </Shell>
  );
}
