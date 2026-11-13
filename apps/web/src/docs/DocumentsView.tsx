import { useCallback, useEffect, useRef, useState } from "react";
import { graphGet, message } from "../graph/api.js";
import { hrefFor, linkClick, to, useRoute } from "../shell/route.js";
import { citationNumbers, linkCitations, type DocumentCitation } from "./citations.js";
import { DocMarkdown } from "./DocMarkdown.js";
import "./docs.css";

interface PageSummary {
  id: string;
  title: string;
  overview: boolean;
  stale: boolean;
  children: PageSummary[];
}
interface DocSummary {
  slug: string;
  title: string;
  core: boolean;
  stale: boolean;
  pages: PageSummary[];
}
interface PageRef {
  id: string;
  title: string;
}
interface PageRead {
  revision: number;
  document: { slug: string; title: string };
  page: {
    id: string;
    title: string;
    body: string;
    stale: boolean;
    lastWritten: string;
    graphRevision: number;
  };
  citations: DocumentCitation[];
  stale: { id: string; title: string; revised: string | null }[];
  prev: PageRef | null;
  next: PageRef | null;
}
interface RawView {
  markdown: string;
  nextCursor?: string;
  revision: number;
}

const COMPACT = "(max-width: 1099px)";
function useCompact(): boolean {
  const [compact, setCompact] = useState(() => window.matchMedia(COMPACT).matches);
  useEffect(() => {
    const query = window.matchMedia(COMPACT);
    const update = () => {
      setCompact(query.matches);
    };
    query.addEventListener("change", update);
    return () => {
      query.removeEventListener("change", update);
    };
  }, []);
  return compact;
}

/** Calls `onEscape` for Escape while `active`. */
function useEscape(active: boolean, onEscape: () => void) {
  useEffect(() => {
    if (!active) return;
    const key = (e: KeyboardEvent) => {
      if (e.key === "Escape") onEscape();
    };
    document.addEventListener("keydown", key);
    return () => {
      document.removeEventListener("keydown", key);
    };
  });
}

const firstPage = (doc: DocSummary | undefined): PageSummary | undefined =>
  doc?.pages.find((p) => p.overview) ?? doc?.pages[0];

const promptFor = (title: string) =>
  `Write the ${title} document for this cboard project following graph_guide's document convention: Overview page first, cite graph nodes with [[cite:<id>]].`;

function PageList({
  projectId,
  doc,
  pages,
  current,
  onGo,
}: {
  projectId: string;
  doc: string;
  pages: PageSummary[];
  current: string | null;
  onGo: () => void;
}) {
  return (
    <ul>
      {pages.map((p) => {
        const target = to(projectId, "docs", { doc, page: p.id });
        return (
          <li key={p.id}>
            <a
              href={hrefFor(target)}
              aria-current={p.id === current ? "page" : undefined}
              onClick={(e) => {
                linkClick(target)(e);
                onGo();
              }}
            >
              <span>{p.title}</span>
              {p.stale ? (
                <>
                  <span className="doc-stale-dot" aria-hidden="true" />
                  <span className="sr-only"> (may be out of date)</span>
                </>
              ) : null}
            </a>
            {p.children.length ? (
              <PageList
                projectId={projectId}
                doc={doc}
                pages={p.children}
                current={current}
                onGo={onGo}
              />
            ) : null}
          </li>
        );
      })}
    </ul>
  );
}

/** Documents (ADR 0002): agent-written pages with numbered citations, plus the raw graph listing. */
export function DocumentsView({ projectId, doc }: { projectId: string; doc: string }) {
  const route = useRoute();
  const compact = useCompact();
  const [tree, setTree] = useState<DocSummary[] | null>(null);
  const [treeError, setTreeError] = useState("");
  const [read, setRead] = useState<PageRead | null>(null);
  const [readError, setReadError] = useState("");
  const [raw, setRaw] = useState<RawView | null>(null);
  const [showRaw, setShowRaw] = useState(false);
  const [rawError, setRawError] = useState("");
  const [outline, setOutline] = useState<{ id: string; text: string; level: number }[]>([]);
  const [navOpen, setNavOpen] = useState(false);
  const [cite, setCite] = useState<number | null>(null);
  const [copied, setCopied] = useState("");
  const contentsButton = useRef<HTMLButtonElement>(null);
  const closeNav = useRef<HTMLButtonElement>(null);
  const trigger = useRef<HTMLElement | null>(null);
  const panelClose = useRef<HTMLButtonElement>(null);
  const body = useRef<HTMLDivElement>(null);
  const title = useRef<HTMLHeadingElement>(null);
  const loaded = useRef(false);

  useEffect(() => {
    let live = true;
    setTree(null);
    setTreeError("");
    void graphGet<{ documents: DocSummary[] }>(`projects/${projectId}/documents`).then(
      (t) => {
        if (live) setTree(t.documents);
      },
      (e: unknown) => {
        if (live) setTreeError(message(e));
      },
    );
    return () => {
      live = false;
    };
  }, [projectId]);

  const summary = tree?.find((d) => d.slug === doc);
  const pageId = route.page ?? firstPage(summary)?.id ?? null;

  useEffect(() => {
    setRead(null);
    setReadError("");
    setCite(null);
    if (!pageId) return;
    let live = true;
    void graphGet<PageRead>(`projects/${projectId}/documents/${doc}/pages/${pageId}`).then(
      (r) => {
        if (live) setRead(r);
      },
      (e: unknown) => {
        if (live) setReadError(message(e));
      },
    );
    return () => {
      live = false;
    };
  }, [projectId, doc, pageId]);

  useEffect(() => {
    setShowRaw(false);
    setRaw(null);
    setRawError("");
  }, [projectId, doc]);

  // Heading ids and the "On this page" outline come from the rendered page.
  useEffect(() => {
    const heads = [...(body.current?.querySelectorAll("h2, h3") ?? [])];
    heads.forEach((h, i) => {
      h.id = `doc-h-${String(i)}`;
    });
    setOutline(
      heads.map((h) => ({
        id: h.id,
        text: h.textContent,
        level: h.tagName === "H2" ? 2 : 3,
      })),
    );
  }, [read, showRaw]);

  // After a page change, move focus to the title and scroll back to the top.
  useEffect(() => {
    if (!read) return;
    if (loaded.current) {
      title.current?.focus({ preventScroll: true });
      document.getElementById("app-content")?.scrollTo(0, 0);
    }
    loaded.current = true;
  }, [read]);

  const loadRaw = useCallback(
    (cursor?: string) => {
      const suffix = cursor ? `?cursor=${encodeURIComponent(cursor)}` : "";
      void graphGet<RawView>(`projects/${projectId}/views/${doc}${suffix}`).then(
        (v) => {
          setRaw((old) => (cursor && old ? { ...v, markdown: `${old.markdown}\n${v.markdown}` } : v));
        },
        (e: unknown) => {
          setRawError(message(e));
        },
      );
    },
    [projectId, doc],
  );

  const closeDrawer = useCallback((restore: boolean) => {
    setNavOpen(false);
    if (restore) contentsButton.current?.focus();
  }, []);
  useEscape(navOpen && compact, () => {
    closeDrawer(true);
  });
  useEffect(() => {
    if (navOpen && compact) closeNav.current?.focus();
  }, [navOpen, compact]);

  const openCite = useCallback((n: number, el: HTMLElement) => {
    trigger.current = el;
    setCite(n);
  }, []);
  const closeCite = useCallback(() => {
    setCite(null);
    const el = trigger.current;
    // Re-find the marker by label if the page re-rendered it in the meantime.
    (el?.isConnected
      ? el
      : document.querySelector<HTMLElement>(`[aria-label="${el?.getAttribute("aria-label") ?? ""}"]`)
    )?.focus();
  }, []);
  useEscape(cite !== null, closeCite);
  useEffect(() => {
    if (cite !== null) panelClose.current?.focus();
  }, [cite]);

  async function exportMarkdown() {
    try {
      const response = await fetch(`/v1/graph/projects/${projectId}/documents/${doc}/export`, {
        credentials: "same-origin",
      });
      if (!response.ok) throw new Error(`Export failed (${String(response.status)})`);
      const url = URL.createObjectURL(
        new Blob([await response.text()], { type: "text/markdown;charset=utf-8" }),
      );
      const a = document.createElement("a");
      a.href = url;
      a.download = `cboard-${doc}.md`;
      a.click();
      URL.revokeObjectURL(url);
    } catch (e) {
      setReadError(message(e));
    }
  }

  function copy(text: string) {
    navigator.clipboard.writeText(text).then(
      () => {
        setCopied("Copied");
      },
      () => {
        setCopied("Copy failed: select the text and copy it");
      },
    );
  }

  const numbers = read ? citationNumbers(read.citations) : null;
  const active = cite === null ? undefined : read?.citations.find((c) => c.number === cite);
  const docTitle = summary?.title ?? doc;
  const empty = !!summary && summary.pages.length === 0;
  const canRaw = !!summary?.core;
  const panelBody = active ? (
    <>
      <p className="app-eyebrow">Citation {active.number}</p>
      <h2 id="doc-cite-title">{active.available ? active.title : "Unavailable node"}</h2>
      {active.available ? (
        <>
          <p className="doc-cite-meta">
            {active.type ?? "node"}
            {active.status ? ` · ${active.status}` : ""}
          </p>
          <p>
            <a
              href={hrefFor(to(projectId, "graph", { nodeId: active.nodeId }))}
              onClick={linkClick(to(projectId, "graph", { nodeId: active.nodeId }))}
            >
              Open in graph
            </a>
          </p>
          <h3>Sources</h3>
          {active.sources.length ? (
            <ul>
              {active.sources.map((s) => (
                <li key={s}>{s}</li>
              ))}
            </ul>
          ) : (
            <p className="app-muted">No sources recorded.</p>
          )}
        </>
      ) : (
        <p className="app-muted">This node was withdrawn or is not visible to you.</p>
      )}
    </>
  ) : null;

  return (
    <div className="doc-view" data-panel={active ? "open" : "closed"}>
      <div
        className="doc-index-wrap"
        data-open={navOpen}
        role={compact && navOpen ? "dialog" : undefined}
        aria-label={compact && navOpen ? "Contents" : undefined}
      >
        <button
          type="button"
          className="doc-scrim"
          tabIndex={-1}
          aria-hidden="true"
          onClick={() => {
            closeDrawer(true);
          }}
        />
        <aside className="doc-index">
          <button
            ref={closeNav}
            type="button"
            className="app-button doc-drawer-close"
            onClick={() => {
              closeDrawer(true);
            }}
          >
            Close contents
          </button>
          <nav aria-label="Documents">
            <p className="app-eyebrow doc-index-heading">Documents</p>
            <ul className="doc-docs">
              {(tree ?? []).map((d) => {
                const target = to(projectId, "docs", { doc: d.slug });
                return (
                  <li key={d.slug}>
                    <a
                      className="doc-docs-title"
                      href={hrefFor(target)}
                      aria-current={d.slug === doc && !d.pages.length ? "page" : undefined}
                      data-current-doc={d.slug === doc}
                      onClick={(e) => {
                        linkClick(target)(e);
                        closeDrawer(false);
                      }}
                    >
                      <span>{d.title}</span>
                      {d.stale ? (
                        <>
                          <span className="doc-stale-dot" aria-hidden="true" />
                          <span className="sr-only"> (may be out of date)</span>
                        </>
                      ) : null}
                    </a>
                    {d.pages.length ? (
                      <PageList
                        projectId={projectId}
                        doc={d.slug}
                        pages={d.pages}
                        current={d.slug === doc ? pageId : null}
                        onGo={() => {
                          closeDrawer(false);
                        }}
                      />
                    ) : null}
                  </li>
                );
              })}
            </ul>
          </nav>
          {outline.length && !showRaw ? (
            <nav aria-label="On this page" className="doc-outline">
              <p className="app-eyebrow">On this page</p>
              <ol>
                {outline.map((h) => (
                  <li key={h.id} data-level={h.level}>
                    <a
                      href={`#${h.id}`}
                      onClick={(e) => {
                        e.preventDefault();
                        document.getElementById(h.id)?.scrollIntoView({ block: "start" });
                        closeDrawer(false);
                      }}
                    >
                      {h.text}
                    </a>
                  </li>
                ))}
              </ol>
            </nav>
          ) : null}
        </aside>
      </div>

      <article className="graph-document doc-article" aria-labelledby="doc-title">
        <div className="doc-toolbar">
          <button
            ref={contentsButton}
            type="button"
            className="app-button doc-contents-button"
            aria-expanded={navOpen}
            onClick={() => {
              setNavOpen(true);
            }}
          >
            Contents
          </button>
          <span className="app-pill">Written by agents · from graph</span>
          <span className="doc-toolbar-actions">
            {canRaw ? (
              <button
                type="button"
                className="app-button"
                aria-pressed={showRaw}
                onClick={() => {
                  if (!showRaw && !raw) loadRaw();
                  setShowRaw(!showRaw);
                }}
              >
                Raw graph listing
              </button>
            ) : null}
            <button
              type="button"
              className="app-button"
              disabled={!summary || empty}
              onClick={() => {
                void exportMarkdown();
              }}
            >
              Export Markdown
            </button>
            <button
              type="button"
              className="app-button"
              onClick={() => {
                window.print();
              }}
            >
              Print / PDF
            </button>
          </span>
        </div>

        {treeError || readError ? (
          <p role="alert" className="app-error">
            {treeError || readError}
          </p>
        ) : null}

        {showRaw ? (
          <section aria-label="Raw graph listing">
            <p className="app-eyebrow">{docTitle}</p>
            <h1 id="doc-title" ref={title} tabIndex={-1} className="doc-title">
              Raw graph listing
            </h1>
            {rawError ? (
              <p role="alert" className="app-error">
                {rawError}
              </p>
            ) : null}
            {raw ? (
              <>
                <div className="doc-markdown" ref={body}>
                  <DocMarkdown markdown={raw.markdown} projectId={projectId} />
                </div>
                {raw.nextCursor ? (
                  <button
                    type="button"
                    className="app-button"
                    onClick={() => {
                      loadRaw(raw.nextCursor);
                    }}
                  >
                    Load more
                  </button>
                ) : null}
                <footer className="doc-foot">
                  <span>Graph revision {raw.revision}</span>
                  <span>Structurally checked, not verified</span>
                </footer>
              </>
            ) : !rawError ? (
              <p className="app-muted">Loading listing…</p>
            ) : null}
          </section>
        ) : !tree && !treeError ? (
          <p className="app-muted">Loading documents…</p>
        ) : tree && !summary ? (
          <p className="app-muted">This document is not available.</p>
        ) : empty ? (
          <section>
            <p className="app-eyebrow">{docTitle}</p>
            <h1 id="doc-title" ref={title} tabIndex={-1} className="doc-title">
              No document yet
            </h1>
            <p>
              Nothing has been written for {docTitle} yet. Ask your agent to write it from the
              graph. Copy this prompt and give it to your agent:
            </p>
            <pre className="doc-prompt">{promptFor(docTitle)}</pre>
            <button
              type="button"
              className="app-button"
              data-variant="primary"
              onClick={() => {
                copy(promptFor(docTitle));
              }}
            >
              Copy prompt
            </button>
            <p role="status" className="app-muted">
              {copied}
            </p>
          </section>
        ) : read ? (
          <>
            <p className="app-eyebrow">{read.document.title}</p>
            <h1 id="doc-title" ref={title} tabIndex={-1} className="doc-title">
              {read.page.title}
            </h1>
            <p className="doc-written">
              Written {read.page.lastWritten.slice(0, 10)} · graph revision{" "}
              {read.page.graphRevision}
            </p>
            {read.page.stale ? (
              <div className="doc-stale" role="note">
                <details>
                  <summary>
                    May be out of date: {read.stale.length}{" "}
                    {read.stale.length === 1 ? "source" : "sources"} changed since this page was
                    written
                  </summary>
                  <ul>
                    {read.stale.map((s) => (
                      <li key={s.id}>{s.title}</li>
                    ))}
                  </ul>
                </details>
              </div>
            ) : null}
            <div className="doc-markdown" ref={body}>
              <DocMarkdown
                markdown={linkCitations(read.page.body, numbers ?? new Map())}
                projectId={projectId}
                onCite={openCite}
                citationCount={read.citations.length}
              />
            </div>
            {read.citations.length ? (
              <ol className="doc-print-citations" aria-hidden="true">
                {read.citations.map((c) => (
                  <li key={c.nodeId} value={c.number}>
                    {c.available ? c.title : "Unavailable node"}
                    {c.sources.length ? `. Sources: ${c.sources.join("; ")}` : ""}
                  </li>
                ))}
              </ol>
            ) : null}
            <nav aria-label="Page navigation" className="doc-pager">
              {read.prev ? (
                <a
                  href={hrefFor(to(projectId, "docs", { doc, page: read.prev.id }))}
                  onClick={linkClick(to(projectId, "docs", { doc, page: read.prev.id }))}
                  rel="prev"
                >
                  <span className="app-muted">Previous</span>
                  <span>{read.prev.title}</span>
                </a>
              ) : (
                <span />
              )}
              {read.next ? (
                <a
                  href={hrefFor(to(projectId, "docs", { doc, page: read.next.id }))}
                  onClick={linkClick(to(projectId, "docs", { doc, page: read.next.id }))}
                  rel="next"
                  className="doc-pager-next"
                >
                  <span className="app-muted">Next</span>
                  <span>{read.next.title}</span>
                </a>
              ) : null}
            </nav>
            <footer className="doc-foot">
              <span>Graph revision {read.revision}</span>
              <span>Structurally checked, not verified</span>
            </footer>
          </>
        ) : !readError ? (
          <p className="app-muted">Loading page…</p>
        ) : null}
      </article>

      {active ? (
        compact ? (
          <div className="doc-cite-panel" role="dialog" aria-labelledby="doc-cite-title">
            {panelBody}
            <button ref={panelClose} type="button" className="app-button" onClick={closeCite}>
              Close
            </button>
          </div>
        ) : (
          <aside className="doc-cite-panel" aria-label="Citation">
            {panelBody}
            <button ref={panelClose} type="button" className="app-button" onClick={closeCite}>
              Close
            </button>
          </aside>
        )
      ) : null}
    </div>
  );
}
