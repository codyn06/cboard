import { useEffect, useState } from "react";

/**
 * App routes. Every view has its own address so it can be linked and the back button works:
 *   /projects/{id}/boards[/{boardId}]   whiteboards
 *   /projects/{id}/graph[?node={id}]    knowledge graph, optionally with a node selected
 *   /projects/{id}/docs[/{doc}[/{pageId}]]  documents and their pages (a doc is its slug)
 *   /projects/{id}/journal              the human and AI journals
 * Anything else (including `/`) is the graph of the first project the visitor can see.
 * `/legacy` is handled before this router (main.tsx).
 */
export type Surface = "boards" | "graph" | "docs" | "journal";
export const DOC_KINDS = ["prd", "research", "plan", "handoff"] as const;
export type DocKind = (typeof DOC_KINDS)[number];
/** Labels of the core documents; other documents are labelled by their own title. */
export const DOC_LABEL: Record<DocKind, string> & Record<string, string | undefined> = {
  prd: "Requirements",
  research: "Research",
  plan: "Plan",
  handoff: "Handoff",
};

export interface AppRoute {
  projectId: string | null;
  surface: Surface;
  boardId: string | null;
  /** Document slug (a core kind or any further document the project has). */
  doc: string;
  /** Page id inside the document; null = the document's default page. */
  page: string | null;
  nodeId: string | null;
  /** Graph focus mode: 0 = whole graph, 1 or 2 = that many levels around `nodeId`. */
  focus: 0 | 1 | 2;
}

const PATTERN = /^\/projects\/([^/]+)\/(boards|graph|docs|journal)(?:\/([^/]+))?(?:\/([^/]+))?\/?$/;
const isSlug = (v: string | undefined): v is string => !!v && /^[a-z0-9-]+$/.test(v);

export function parseRoute(pathname: string, search: string): AppRoute {
  const home: AppRoute = {
    projectId: null,
    surface: "graph",
    boardId: null,
    doc: "prd",
    page: null,
    nodeId: null,
    focus: 0,
  };
  const match = PATTERN.exec(pathname);
  if (!match?.[1]) return home;
  try {
    const projectId = decodeURIComponent(match[1]);
    const surface = match[2] as Surface;
    if (surface !== "docs" && match[4]) return home;
    const rest = match[3] ? decodeURIComponent(match[3]) : undefined;
    const query = new URLSearchParams(search);
    const nodeId = surface === "graph" ? query.get("node") : null;
    const depth = query.get("focus");
    return {
      projectId,
      surface,
      boardId: surface === "boards" ? (rest ?? null) : null,
      doc: surface === "docs" && isSlug(rest) ? rest : "prd",
      page: surface === "docs" && isSlug(rest) && match[4] ? decodeURIComponent(match[4]) : null,
      nodeId,
      focus: nodeId && (depth === "1" || depth === "2") ? (Number(depth) as 1 | 2) : 0,
    };
  } catch {
    return home;
  }
}

export function hrefFor(route: AppRoute): string {
  if (!route.projectId) return "/";
  const base = `/projects/${encodeURIComponent(route.projectId)}/${route.surface}`;
  if (route.surface === "boards")
    return route.boardId ? `${base}/${encodeURIComponent(route.boardId)}` : base;
  if (route.surface === "docs")
    return route.page
      ? `${base}/${route.doc}/${encodeURIComponent(route.page)}`
      : `${base}/${route.doc}`;
  if (!route.nodeId) return base;
  const focus = route.focus ? `&focus=${String(route.focus)}` : "";
  return `${base}?node=${encodeURIComponent(route.nodeId)}${focus}`;
}

/** The route for a surface of a project, with that surface's defaults. */
export function to(projectId: string, surface: Surface, extra: Partial<AppRoute> = {}): AppRoute {
  return {
    projectId,
    surface,
    boardId: null,
    doc: "prd",
    page: null,
    nodeId: null,
    focus: 0,
    ...extra,
  };
}

const CHANGE = "cboard:navigate";

/** Client-side navigation: updates the address and tells every useRoute() listener. */
export function navigate(route: AppRoute, options: { replace?: boolean } = {}): void {
  const href = hrefFor(route);
  if (href === location.pathname + location.search) return;
  if (options.replace) history.replaceState(null, "", href);
  else history.pushState(null, "", href);
  window.dispatchEvent(new Event(CHANGE));
}

/** For <a href> clicks: let modified clicks open a new tab, handle plain ones in place. */
export function linkClick(route: AppRoute) {
  return (e: React.MouseEvent<HTMLAnchorElement>) => {
    if (e.metaKey || e.ctrlKey || e.shiftKey || e.altKey || e.button !== 0) return;
    e.preventDefault();
    navigate(route);
  };
}

export function useRoute(): AppRoute {
  const read = () => parseRoute(location.pathname, location.search);
  const [route, setRoute] = useState(read);
  useEffect(() => {
    const update = () => {
      setRoute(read());
    };
    window.addEventListener("popstate", update);
    window.addEventListener(CHANGE, update);
    return () => {
      window.removeEventListener("popstate", update);
      window.removeEventListener(CHANGE, update);
    };
  }, []);
  return route;
}
