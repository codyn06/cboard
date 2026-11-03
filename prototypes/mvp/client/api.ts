import type { AgentToken, Board, ProjectDetail, Role, User, Visibility } from "../shared/types";

export class ApiFailure extends Error {
  constructor(
    readonly status: number,
    readonly code: string,
    message: string,
  ) {
    super(message);
  }
}

async function call<T>(method: string, path: string, body?: unknown): Promise<T> {
  const init: RequestInit = { method, credentials: "same-origin" };
  if (body !== undefined) {
    init.headers = { "content-type": "application/json" };
    init.body = JSON.stringify(body);
  }
  const res = await fetch(path, init);
  const data = (await res.json().catch(() => ({}))) as {
    error?: { code: string; message: string };
  };
  if (!res.ok)
    throw new ApiFailure(
      res.status,
      data.error?.code ?? "ERROR",
      data.error?.message ?? res.statusText,
    );
  return data as T;
}

export const api = {
  me: () => call<{ user: User | null; principal: string }>("GET", "/api/me"),
  users: () => call<{ users: User[] }>("GET", "/api/users"),
  login: (userId: string) => call<{ user: User }>("POST", "/api/login", { userId }),
  logout: () => call<{ ok: true }>("POST", "/api/logout"),
  projects: () => call<{ projects: ProjectDetail[] }>("GET", "/api/projects"),
  project: (id: string) => call<ProjectDetail>("GET", `/api/projects/${id}`),
  setVisibility: (id: string, visibility: Visibility) =>
    call<ProjectDetail>("PATCH", `/api/projects/${id}`, { visibility }),
  setMember: (id: string, userId: string, role: Role) =>
    call<ProjectDetail>("PUT", `/api/projects/${id}/members/${userId}`, { role }),
  createBoard: (
    id: string,
    body: { surface: "human" | "ai"; name: string; sourceBoardIds?: string[] },
  ) => call<Board>("POST", `/api/projects/${id}/boards`, body),
  patchBoard: (boardId: string, body: { name?: string; archived?: boolean }) =>
    call<Board>("PATCH", `/api/boards/${boardId}`, body),
  tokens: (id: string) => call<{ tokens: AgentToken[] }>("GET", `/api/projects/${id}/tokens`),
  createToken: (id: string, label: string) =>
    call<AgentToken>("POST", `/api/projects/${id}/tokens`, { label }),
  revokeToken: (id: string, tokenId: string) =>
    call<AgentToken>("POST", `/api/projects/${id}/tokens/${tokenId}/revoke`),
};

export function initials(name: string): string {
  return (
    name
      .split(/\s+/)
      .map((p) => p[0] ?? "")
      .join("")
      .slice(0, 2)
      .toUpperCase() || "?"
  );
}
