import { useEffect, useMemo, useState } from "react";
import { graphGet, message } from "../graph/api.js";
import { Icon } from "../shell/Icon.js";
import { DOC_KINDS, DOC_LABEL, hrefFor, linkClick, to, type DocKind } from "../shell/route.js";
import "./docs.css";

interface View {
  markdown: string;
  truncated: boolean;
  nextCursor?: string;
  revision: number;
}

const slug = (i: number) => `doc-section-${String(i)}`;

/** The generated Markdown, with `#node-…` links turned into links to the node in the graph. */
function DocumentContent(props: { markdown: string; projectId: string }) {
  let section = 0;
  return (
    <div className="doc-markdown">
      {props.markdown.split("\n").map((line, i) => {
        const anchor = /^<a id="(node-[\w-]+)"><\/a>$/.exec(line);
        if (anchor) return <span id={anchor[1]} key={i} />;
        const parts = line.split(/(\[[^\]]*\]\(#node-[\w-]+\))/g).map((part, j) => {
          const link = /^\[([^\]]*)\]\(#node-([\w-]+)\)$/.exec(part);
          if (!link?.[2]) return part;
          const target = to(props.projectId, "graph", { nodeId: link[2] });
          return (
            <a className="doc-node-link" key={j} href={hrefFor(target)} onClick={linkClick(target)}>
              {link[1] || "Open node"}
            </a>
          );
        });
        if (line.startsWith("# "))
          return (
            <h2 key={i} id={slug(section++)}>
              {line.slice(2)}
            </h2>
          );
        if (line.startsWith("## ")) return <h3 key={i}>{line.slice(3)}</h3>;
        if (line.startsWith("### ")) return <h4 key={i}>{line.slice(4)}</h4>;
        return line ? <p key={i}>{parts}</p> : null;
      })}
    </div>
  );
}

/** Read-only document views generated from the graph (D-16), one per kind. */
export function DocumentsView({ projectId, doc }: { projectId: string; doc: DocKind }) {
  const [view, setView] = useState<View | null>(null);
  const [error, setError] = useState("");

  useEffect(() => {
    setView(null);
    setError("");
    let live = true;
    void graphGet<View>(`projects/${projectId}/views/${doc}`).then(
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
  }, [projectId, doc]);

  const outline = useMemo(
    () =>
      (view?.markdown.split("\n") ?? [])
        .filter((l) => l.startsWith("# "))
        .map((l) => l.slice(2))
        .slice(0, 40),
    [view],
  );

  function download() {
    if (!view) return;
    const url = URL.createObjectURL(
      new Blob([view.markdown], { type: "text/markdown;charset=utf-8" }),
    );
    const a = document.createElement("a");
    a.href = url;
    a.download = `cboard-${doc}.md`;
    a.click();
    URL.revokeObjectURL(url);
  }

  function loadMore() {
    if (!view?.nextCursor) return;
    void graphGet<View>(`projects/${projectId}/views/${doc}?cursor=${view.nextCursor}`)
      .then((next) => {
        setView({ ...next, markdown: view.markdown + "\n" + next.markdown });
      })
      .catch((e: unknown) => {
        setError(message(e));
      });
  }

  return (
    <div className="doc-view">
      <aside className="doc-index">
        <nav aria-label="Document views">
          <p className="app-eyebrow doc-index-heading">Document views</p>
          <ul>
            {DOC_KINDS.map((kind) => {
              const target = to(projectId, "docs", { doc: kind });
              return (
                <li key={kind}>
                  <a
                    href={hrefFor(target)}
                    onClick={linkClick(target)}
                    aria-current={kind === doc ? "page" : undefined}
                  >
                    <Icon name="doc" />
                    {DOC_LABEL[kind]}
                  </a>
                </li>
              );
            })}
          </ul>
        </nav>
        {outline.length ? (
          <nav aria-label="In this view" className="doc-outline">
            <p className="app-eyebrow">In this view</p>
            <ol>
              {outline.map((title, i) => (
                <li key={i}>
                  <a
                    href={`#${slug(i)}`}
                    onClick={(e) => {
                      e.preventDefault();
                      document.getElementById(slug(i))?.scrollIntoView({ block: "start" });
                    }}
                  >
                    {title}
                  </a>
                </li>
              ))}
            </ol>
          </nav>
        ) : null}
      </aside>
      <article className="graph-document doc-article" aria-labelledby="doc-title">
        <header className="doc-head">
          <span className="app-pill">Read-only · from graph</span>
          <button
            type="button"
            className="app-button"
            data-variant="primary"
            disabled={!view}
            onClick={download}
          >
            Export Markdown
          </button>
        </header>
        <h2 id="doc-title" className="doc-title">
          {DOC_LABEL[doc]}
        </h2>
        {error ? (
          <p role="alert" className="app-error">
            {error}
          </p>
        ) : null}
        {view ? (
          <>
            <DocumentContent markdown={view.markdown} projectId={projectId} />
            {view.nextCursor ? (
              <button type="button" className="app-button" onClick={loadMore}>
                Load more
              </button>
            ) : null}
            <footer className="doc-foot">
              <span>Graph revision {view.revision}</span>
              <span>Structurally checked, not verified</span>
            </footer>
          </>
        ) : !error ? (
          <p className="app-muted">Loading view…</p>
        ) : null}
        <p className="app-muted doc-hint">
          To change a view, an agent updates its source graph through an authenticated
          contribution.
        </p>
      </article>
    </div>
  );
}
