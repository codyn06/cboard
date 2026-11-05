import { useEffect, useState } from "react";

/**
 * App routes. Every view has its own address so it can be linked and the back button works:
 *   /projects/{id}/boards[/{boardId}]   whiteboards
 *   /projects/{id}/graph[?node={id}]    knowledge graph, optionally with a node selected
 *   /projects/{id}/docs[/{kind}]        generated document views
 * Anything else (including `/`) is the graph of the first project the visitor can see.
 * `/legacy` is handled before this router (main.tsx).
 */
export type Surface = "boards" | "graph" | "docs";
export const DOC_KINDS = ["prd", "research", "plan", "handoff"] as const;
export type DocKind = (typeof DOC_KINDS)[number];
export const DOC_LABEL: Record<DocKind, string> = {
  prd: "Requirements",
  research: "Research",
  plan: "Plan",
  handoff: "Handoff",
};

export interface AppRoute {
  projectId: string | null;
  surface: Surface;
  boardId: string | null;
  doc: DocKind;
  nodeId: string | null;
}

const PATTERN = /^\/projects\/([^/]+)\/(boards|graph|docs)(?:\/([^/]+))?\/?$/;
const isDoc = (v: string | undefined): v is DocKind => DOC_KINDS.includes(v as DocKind);

export function parseRoute(pathname: string, search: string): AppRoute {
  const home: AppRoute = {
    projectId: null,
    surface: "graph",
    boardId: null,
    doc: "prd",
    nodeId: null,
  };
  const match = PATTERN.exec(pathname);
  if (!match?.[1]) return home;
  try {
    const projectId = decodeURIComponent(match[1]);
    const surface = match[2] as Surface;
    const rest = match[3] ? decodeURIComponent(match[3]) : undefined;
    return {
      projectId,
      surface,
      boardId: surface === "boards" ? (rest ?? null) : null,
      doc: surface === "docs" && isDoc(rest) ? rest : "prd",
      nodeId: surface === "graph" ? new URLSearchParams(search).get("node") : null,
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
  if (route.surface === "docs") return `${base}/${route.doc}`;
  return route.nodeId ? `${base}?node=${encodeURIComponent(route.nodeId)}` : base;
}

/** The route for a surface of a project, with that surface's defaults. */
export function to(projectId: string, surface: Surface, extra: Partial<AppRoute> = {}): AppRoute {
  return { projectId, surface, boardId: null, doc: "prd", nodeId: null, ...extra };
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
