/**
 * Board routes: `/projects/{projectId}/boards` (project page, first board selected) and
 * `/projects/{projectId}/boards/{boardId}`. Everything else stays with the graph workspace
 * (`/`) or the legacy evidence UI (`/legacy`).
 */
export interface BoardRoute {
  projectId: string;
  boardId: string | null;
}

const PATTERN = /^\/projects\/([^/]+)\/boards(?:\/([^/]+))?\/?$/;

export function parseBoardRoute(pathname: string): BoardRoute | null {
  const match = PATTERN.exec(pathname);
  if (!match?.[1]) return null;
  try {
    return {
      projectId: decodeURIComponent(match[1]),
      boardId: match[2] ? decodeURIComponent(match[2]) : null,
    };
  } catch {
    return null;
  }
}

export function boardsHref(projectId: string, boardId?: string | null): string {
  const base = `/projects/${encodeURIComponent(projectId)}/boards`;
  return boardId ? `${base}/${encodeURIComponent(boardId)}` : base;
}
