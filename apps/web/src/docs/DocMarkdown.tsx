import { useMemo } from "react";
import ReactMarkdown, { defaultUrlTransform, type Components } from "react-markdown";
import remarkGfm from "remark-gfm";
import { hrefFor, linkClick, to } from "../shell/route.js";
import { CITE_SCHEME } from "./citations.js";

const urlTransform = (url: string) =>
  url.startsWith(CITE_SCHEME) ? url : defaultUrlTransform(url);

interface Props {
  markdown: string;
  projectId: string;
  /** Called with the citation number and the marker button; omit where citations do not apply. */
  onCite?: (number: number, trigger: HTMLElement) => void;
  /** Number of resolved citations; a citation link outside 1..count renders nothing. */
  citationCount?: number;
  /** Level (2-6) rendered for a Markdown h1; deeper headings shift with it, capped at h6. */
  headingLevel?: number;
}

/**
 * Renders page Markdown. Raw HTML is not rendered (no rehype-raw). The page title is the only h1,
 * so an h1 in a body becomes an h2. Images are never loaded. Citation links become numbered superscript buttons; `#node-<id>`
 * links (the generated listing) open the node in the graph.
 */
export function DocMarkdown({
  markdown,
  projectId,
  onCite,
  citationCount = 0,
  headingLevel,
}: Props) {
  // Stable identity: a new components object would remount every link (and lose button focus).
  const components = useMemo<Components>(() => build(projectId, onCite, citationCount, headingLevel), [projectId, onCite, citationCount, headingLevel]);
  return (
    <ReactMarkdown remarkPlugins={[remarkGfm]} urlTransform={urlTransform} components={components}>
      {markdown}
    </ReactMarkdown>
  );
}

const HEADINGS = ["h1", "h2", "h3", "h4", "h5", "h6"] as const;

function build(
  projectId: string,
  onCite: Props["onCite"],
  citationCount: number,
  headingLevel?: number,
): Components {
  // Nested in a larger page (a journal entry): every body heading sits below the host heading.
  const shifted: Components =
    headingLevel === undefined
      ? {}
      : Object.fromEntries(
          HEADINGS.map((tag, i) => {
            const Tag = HEADINGS[Math.min(5, Math.max(2, headingLevel) - 1 + i)] ?? "h6";
            return [tag, ({ children }: { children?: React.ReactNode }) => <Tag>{children}</Tag>];
          }),
        );
  return {
    h1: ({ children }) => <h2>{children}</h2>,
    ...shifted,
    // Agent-written Markdown must not make the reader's browser fetch remote images (tracking,
    // data leaks through the URL): show the alt text instead.
    img: ({ alt }) => (alt ? <span className="doc-img-alt">{alt}</span> : null),
    a: ({ href = "", children }) => {
      if (href.startsWith(CITE_SCHEME)) {
        const n = Number(href.slice(CITE_SCHEME.length));
        if (!onCite || !Number.isInteger(n) || n < 1 || n > citationCount) return null;
        return (
          <sup className="doc-cite-sup">
            <button
              type="button"
              className="doc-cite"
              aria-label={`Citation ${String(n)}`}
              aria-haspopup="dialog"
              onClick={(e) => {
                onCite(n, e.currentTarget);
              }}
            >
              {n}
            </button>
          </sup>
        );
      }
      const node = /^#node-([\w-]+)$/.exec(href)?.[1];
      if (node) {
        const target = to(projectId, "graph", { nodeId: node });
        return (
          <a className="doc-node-link" href={hrefFor(target)} onClick={linkClick(target)}>
            {children || "Open node"}
          </a>
        );
      }
      if (href.startsWith("#")) return <>{children}</>;
      return (
        <a href={href} target="_blank" rel="noopener noreferrer">
          {children}
        </a>
      );
    },
  };
}
